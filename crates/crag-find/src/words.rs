//! Words as the index keeps them: letters and digits in lower case, a light
//! English ending cut off, and one number each.

/// Set in the number of a word, so that no word is taken for a word piece.
pub const WORD: u32 = 1 << 31;

fn number(word: &[u8]) -> u32 {
    let h = word.iter().fold(0x811c_9dc5u32, |h, c| {
        (h ^ u32::from(*c)).wrapping_mul(0x0100_0193)
    });
    (h ^ (h >> 15)) | WORD
}

/// Cut the ending off `w`, so that `saves`, `saved` and `saving` are one word.
fn stem(w: &mut Vec<u8>) {
    if w.len() <= 3 || w[w.len() - 1].is_ascii_digit() {
        return;
    }
    const ENDINGS: [(&[u8], &[u8]); 9] = [
        (b"ies", b"y"),
        (b"sses", b"ss"),
        (b"ings", b""),
        (b"ing", b""),
        (b"edly", b""),
        (b"ed", b""),
        (b"ly", b""),
        (b"es", b""),
        (b"s", b""),
    ];
    for (ending, instead) in ENDINGS {
        if w.ends_with(ending)
            && w.len() - ending.len() + instead.len() >= 3
            && !(ending == b"s" && w.ends_with(b"ss"))
        {
            w.truncate(w.len() - ending.len());
            w.extend_from_slice(instead);
            break;
        }
    }
    let n = w.len();
    if n > 3 && w[n - 1] == w[n - 2] && !b"aeiouls".contains(&w[n - 1]) {
        w.pop();
    }
    if w.len() > 3 && w.last() == Some(&b'e') {
        w.pop();
    }
    if w.len() > 3 && w.last() == Some(&b'y') {
        w.pop();
        w.push(b'i');
    }
}

/// Call `f` with the number of each word of `text`, and where the word starts
/// and ends.
pub fn each(text: &str, mut f: impl FnMut(u32, usize, usize)) {
    let mut word: Vec<u8> = Vec::with_capacity(32);
    let mut from = 0;
    let mut end = |word: &mut Vec<u8>, from: usize, to: usize| {
        if !word.is_empty() {
            stem(word);
            f(number(word), from, to);
            word.clear();
        }
    };
    for (i, c) in text.char_indices() {
        if !c.is_alphanumeric() {
            end(&mut word, from, i);
            continue;
        }
        if word.is_empty() {
            from = i;
        }
        if c.is_ascii() {
            word.push(c.to_ascii_lowercase() as u8);
        } else {
            for l in c.to_lowercase() {
                word.extend_from_slice(l.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
    end(&mut word, from, text.len());
}

/// Words that say nothing of what a question is about: articles,
/// conjunctions, prepositions, pronouns, auxiliaries with the halves an
/// apostrophe leaves of them, question words and filler. A word that also
/// names a tool or a language (`go`, `make`) is not here.
#[rustfmt::skip]
const COMMON: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "then", "than", "so", "of", "to", "in", "on",
    "at", "by", "for", "with", "from", "as", "into", "onto", "about", "up", "out", "off", "over",
    "not", "no",
    "i", "me", "my", "mine", "we", "us", "our", "ours", "you", "your", "yours", "he", "him",
    "his", "she", "her", "hers", "it", "its", "they", "them", "their", "theirs", "this", "that",
    "these", "those", "there", "here", "some", "any", "all", "each", "every",
    "is", "am", "are", "was", "were", "be", "been", "being", "do", "does", "did", "done", "have",
    "has", "had", "will", "would", "shall", "should", "can", "could", "may", "might", "must",
    "don", "doesn", "didn", "isn", "aren", "wasn", "weren", "won", "wouldn", "couldn", "shouldn",
    "ll", "ve", "re",
    "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
    "lets", "let", "want", "wanna", "just", "like", "please", "ok", "okay", "yes", "yeah", "also",
    "now", "get", "got", "see", "look", "need", "think", "know", "really", "very", "too", "sure",
    "thanks", "thank", "hey", "hi", "hello",
];

/// Whether `word`, in small letters, says nothing of what a question is about.
pub(crate) fn is_common(word: &str) -> bool {
    COMMON.contains(&word)
}

/// The distinct terms a question is asked with, first spelling kept. A hyphen
/// or an underscore holds a term together, as in `gate_v2`. A term of one byte
/// or with no letter or digit is dropped, and so are the common words, unless
/// the question is made of nothing else.
pub fn terms(question: &str) -> Vec<&str> {
    let mut seen = std::collections::BTreeSet::new();
    let all: Vec<(&str, String)> = question
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() > 1 && t.chars().any(char::is_alphanumeric))
        .map(|t| (t, t.to_lowercase()))
        .filter(|(_, low)| seen.insert(low.clone()))
        .collect();
    let telling = |x: &&(&str, String)| !COMMON.contains(&x.1.as_str());
    let any = all.iter().any(|x| telling(&x));
    all.iter()
        .filter(|x| !any || telling(x))
        .map(|x| x.0)
        .collect()
}

/// The numbers of the words a question is looked up by, each once.
pub fn query(question: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for t in terms(question) {
        each(t, |n, _, _| {
            if !out.contains(&n) {
                out.push(n);
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stems(text: &str) -> Vec<String> {
        text.split(' ')
            .map(|w| {
                let mut w = w.as_bytes().to_vec();
                stem(&mut w);
                String::from_utf8(w).unwrap()
            })
            .collect()
    }

    #[test]
    fn the_forms_of_a_word_are_one_word() {
        let one = |t: &str| {
            let mut n = Vec::new();
            each(t, |w, _, _| n.push(w));
            n.iter().all(|x| *x == n[0])
        };
        assert!(one("save saves saved saving Saved SAVING"));
        assert!(one("retry retries retried"));
        assert!(one("stop stops stopped stopping"));
        assert!(one("ÉCOLE école Écoles"));
        assert!(!one("port sport"));
        assert_eq!(
            stems("class ports v2s port5433 is 2024"),
            ["class", "port", "v2s", "port5433", "is", "2024"]
        );
    }

    #[test]
    fn a_word_is_said_with_where_it_stands() {
        let text = "Ünder gate_v2, now.";
        let mut at = Vec::new();
        each(text, |_, a, b| at.push(&text[a..b]));
        assert_eq!(at, ["Ünder", "gate", "v2", "now"]);
        let mut n = Vec::new();
        each(text, |w, _, _| n.push(w));
        assert!(n.iter().all(|w| w & WORD != 0));
    }

    #[test]
    fn a_question_is_asked_by_the_words_that_tell_something() {
        assert_eq!(
            terms("Where is the kettle's gate_v2? KETTLE - go"),
            ["kettle", "gate_v2", "go"]
        );
        assert_eq!(terms("what is it"), ["what", "is", "it"]);
        assert_eq!(terms(" -- ? "), [""; 0]);
        assert_eq!(query("gate gates gated").len(), 1);
    }
}
