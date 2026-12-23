//! The sentences of a note. The encoder reads them one at a time, each under
//! the note's headline, so that a sentence is read in the light of what the
//! note is about. And one of them is what a note is shown by: [`nearest`].

use crate::{wordpiece, words};

/// Shorter than this many characters, a sentence is joined to the next: a few
/// words alone say little.
const SHORTEST: usize = 40;

/// The most sentences of one note that are read.
const MOST: usize = 64;

/// The sentences of `text`, which is on one line, as `(start, end)` in bytes.
/// One ends at `.`, `!` or `?` before a space.
pub fn split(text: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let short = |s: &str| s.chars().count() < SHORTEST;
    for i in 0..bytes.len() {
        let end = i + 1;
        if matches!(bytes[i], b'.' | b'!' | b'?')
            && bytes.get(end).is_none_or(|b| *b == b' ')
            && !short(&text[start..end])
        {
            out.push((start, end));
            start = (end + 1).min(text.len());
        }
    }
    if start < text.len() {
        match out.last_mut() {
            Some(last) if short(&text[start..]) => last.1 = text.len(),
            _ => out.push((start, text.len())),
        }
    }
    out.truncate(MOST);
    out
}

/// What is read of one sentence: the headline, when there is one, and the
/// sentence under it.
pub fn under(headline: &str, sentence: &str) -> String {
    match headline.trim() {
        "" => sentence.to_string(),
        h => format!("{h}\n{sentence}"),
    }
}

/// The sentence of `text` that has the most of `question`, as [`split`] gives
/// it; none when no sentence has any of it.
///
/// A word counts for less the more of the sentences have it, so one the whole
/// note is about does not choose among them. The question's word pieces, all of
/// them together, count as much as one word that stands in one sentence: enough
/// to choose when no whole word is shared, not enough to outweigh two.
pub fn nearest(text: &str, question: &str) -> Option<(usize, usize)> {
    let spans = split(text);
    let asked = words::query(question);
    let pieces = wordpiece::query(question);
    let all = pieces.iter().fold(0.0, |a, p| a + f32::from(p.1)).max(1.0);
    let has: Vec<Vec<bool>> = spans
        .iter()
        .map(|&(a, b)| {
            let mut has = vec![false; asked.len()];
            words::each(&text[a..b], |w, _, _| {
                if let Some(i) = asked.iter().position(|x| *x == w) {
                    has[i] = true;
                }
            });
            has
        })
        .collect();
    let often: Vec<f32> = (0..asked.len())
        .map(|i| has.iter().filter(|h| h[i]).count() as f32)
        .collect();
    let whole: Vec<f32> = has
        .iter()
        .map(|has| {
            let mine = has.iter().zip(&often).filter(|(h, _)| **h);
            mine.fold(0.0, |s, (_, n)| s + 1.0 / n)
        })
        .collect();
    let most = whole.iter().fold(0.0, |a: f32, b| a.max(*b));
    let mut best = (0.0, None);
    for (&(a, b), &whole) in spans.iter().zip(&whole) {
        // All its pieces cannot make up for this many words: a sentence is only
        // cut into pieces, which is most of the work, while it can still win.
        if whole + 1.0 < most {
            continue;
        }
        let own = wordpiece::pieces(&text[a..b], 512);
        let shared = pieces.iter().filter(|p| own.contains(&p.0));
        let score = whole + shared.fold(0.0, |s, p| s + f32::from(p.1)) / all;
        if score > best.0 {
            best = (score, Some((a, b)));
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_shown_by_the_sentence_that_has_the_most_of_the_question() {
        let text = "The kettle database moved to port 5433 on a Friday morning. \
                    The kettle was filled and boiled twice by the whole team. \
                    Restarting the kettle goes through the scheduled task.";
        let of = |q: &str| nearest(text, q).map(|(a, b)| &text[a..b]);
        assert!(of("how is the kettle restarted?")
            .unwrap()
            .starts_with("Restarting"));
        assert!(of("which port").unwrap().starts_with("The kettle database"));
        assert!(of("who boils the kettle").unwrap().contains("boiled"));
        assert_eq!(of("zebra"), None);
        assert_eq!(nearest("", "kettle"), None);
    }

    #[test]
    fn a_short_sentence_goes_with_the_next_and_a_short_end_with_the_last() {
        let text = "Ok. The kettle database moved to port 5433 on Friday. The old port v5.4 answers no more, so change every script. Done.";
        let got: Vec<&str> = split(text).iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(
            got,
            [
                "Ok. The kettle database moved to port 5433 on Friday.",
                "The old port v5.4 answers no more, so change every script. Done."
            ]
        );
        assert_eq!(split(""), []);
        assert_eq!(split("Short."), [(0, 6)]);
        assert_eq!(
            split(&"This sentence has more than forty characters. ".repeat(99)).len(),
            64
        );
    }

    #[test]
    fn a_sentence_is_read_under_the_headline() {
        assert_eq!(under(" Ports ", "It moved."), "Ports\nIt moved.");
        assert_eq!(under(" ", "It moved."), "It moved.");
    }
}
