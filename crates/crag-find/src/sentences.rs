//! The sentences of a note. The encoder reads them one at a time, each under
//! the note's headline, so that a sentence is read in the light of what the
//! note is about.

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

#[cfg(test)]
mod tests {
    use super::*;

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
