//! What a person says who wants to be asked first, and where in a message they said it.
//!
//! crag knows a few English ways to say it, and to end it ([`asks_in`]). An agent
//! understands all the others, in any language, and hands over the sentence it understood
//! and which of the two it is. crag then only looks whether the person wrote that
//! ([`quoted_in`]), and whether it knows the words to mean something else.

use std::ops::Range;

/// Words in which somebody says whether they want to be asked first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskWords {
    /// `true` for "ask me first", `false` for "stop asking me".
    pub first: bool,
    /// The notes their sentence names by number, as in `#12`, `note 12` or `#12 and #13`.
    pub about: Vec<i64>,
    /// Where they are in the message, in bytes.
    pub at: Range<usize>,
}

/// What a person says to be asked first, and what to end that. They are different words,
/// or the sentence that set a mark would take it off as well.
pub fn ask_words(first: bool) -> &'static str {
    ways_to_say(first)[0]
}

/// The ways to say it, the one crag names to people first. Whoever says not to do one of
/// the first ends it as well: "you don't have to ask me about that any more".
fn ways_to_say(first: bool) -> &'static [&'static str] {
    match first {
        true => &[
            "ask me first",
            "ask me before",
            "check with me first",
            "check with me before",
        ],
        false => &["stop asking me", "stop checking with me"],
    }
}

/// What only means it with a word like "don't" before it: "ask me about the total" is no
/// more than that.
const ONLY_TO_END: [&str; 2] = ["ask me", "check with me"];

/// How many words before the phrase can turn it around, as in "you don't have to ask me
/// first", which ends it.
const TURNED_BY: usize = 4;

/// Everything in `text` that says it in one of those ways, in any case and with any space
/// between the words.
pub fn asks_in(text: &str) -> Vec<AskWords> {
    let message = Message::new(text);
    let said = message.says().into_iter();
    said.filter_map(|said| message.ask(said.first?, said.words))
        .collect()
}

/// The notes that `text` says it about right behind the words, as in "ask me first about
/// #12", each with whether to ask first. No agent has to understand that. A number that
/// stands anywhere else can be an issue or a pull request: "merge #12, but ask me first".
pub fn asks_about(text: &str) -> Vec<(i64, bool)> {
    let message = Message::new(text);
    let mut found = Vec::new();
    for said in message.says() {
        let Some(first) = said.first else { continue };
        let behind = said.words.end..message.sentence(&said.words).end;
        let words: Vec<&str> = message.words[behind.clone()]
            .iter()
            .map(|w| &*w.word)
            .collect();
        let is_named = match words[..] {
            ["about", "note" | "notes", ..] => true,
            ["about", number, ..] => number.starts_with('#'),
            _ => false,
        };
        if is_named {
            let notes = message.numbers(behind).into_iter();
            found.extend(notes.map(|note| (note, first)));
        }
    }
    found
}

/// Whether a search is for what somebody wants to be asked first about, as an agent puts it:
/// "ask me first", "asked before changes", "ask_first".
pub fn is_about_asking(query: &str) -> bool {
    let words = query.to_lowercase();
    let words: Vec<&str> = words.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |any: &[&str]| words.iter().any(|word| any.contains(word));
    has(&["ask", "asks", "asked", "asking"]) && has(&["first", "before"])
}

/// Every note `text` names by number, whatever it says of it.
pub fn notes_named(text: &str) -> Vec<i64> {
    let message = Message::new(text);
    message.numbers(0..message.words.len())
}

/// Whether somebody who says this no longer wants to be asked.
pub fn ends_asking(text: &str) -> bool {
    let said = asks_in(text);
    !said.is_empty() && said.iter().all(|said| !said.first)
}

/// Where `text` has the sentence `quote`, which an agent took for somebody's wish to be
/// asked `first`, or for the end of it. Letters count, whatever stands around them: an
/// agent mends quotation marks, capitals and accents. `None` when it is not there, when it
/// is too short to say anything, and when crag knows better: "you don't have to ask me
/// first" does not ask for it, and "ask me first" does not end it.
pub fn quoted_in(text: &str, quote: &str, first: bool) -> Option<AskWords> {
    let at = place_of(text, quote)?;
    let message = Message::new(text);
    let starts = message.words.iter().position(|w| w.at.end > at.start)?;
    let ends = message.words.iter().rposition(|w| w.at.start < at.end)? + 1;
    let sentence = message.sentence(&(starts..ends));
    let mut known = message.says().into_iter();
    let is_other = known.any(|said| said.first != Some(first) && overlap(&said.words, &sentence));
    (!is_other).then(|| AskWords {
        first,
        about: message.numbers(sentence),
        at,
    })
}

/// Whether two places have something in common.
pub fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// One word without what is around it, and what ends after it.
struct Word {
    word: String,
    at: Range<usize>,
    ends_clause: bool,
    ends_sentence: bool,
}

/// One of the ways crag knows, by its words. `first` is `None` for one that is turned into
/// something else: "you didn't ask me first".
struct Said {
    first: Option<bool>,
    words: Range<usize>,
}

struct Message {
    words: Vec<Word>,
}

impl Message {
    fn new(text: &str) -> Message {
        let mut words: Vec<Word> = Vec::new();
        for line in text.lines() {
            for given in line.split_whitespace() {
                let start = given.as_ptr() as usize - text.as_ptr() as usize;
                let word = given.replace('\u{2019}', "'").to_lowercase();
                let is_part = |c: char| c.is_alphanumeric() || c == '#';
                let after = &word[word.trim_end_matches(|c: char| !is_part(c)).len()..];
                let is_dash = !word.contains(is_part);
                let ends_sentence = after.contains(['.', '!', '?', '。', '！', '？']);
                words.push(Word {
                    word: word.trim_matches(|c: char| !is_part(c)).into(),
                    at: start..start + given.len(),
                    ends_clause: is_dash
                        || ends_sentence
                        || after.contains([',', ';', ':', '，', '、', '；', '：']),
                    ends_sentence,
                });
            }
            // Nobody who types breaks a line inside of what belongs together.
            if let Some(last) = words.last_mut() {
                last.ends_clause = true;
                last.ends_sentence |= line.trim().is_empty();
            }
        }
        Message { words }
    }

    fn says(&self) -> Vec<Said> {
        let mut found = Vec::new();
        let mut from = 0;
        while from < self.words.len() {
            let start = from;
            from += 1;
            let one_of = |ways: &[&'static str]| {
                let mut ways = ways.iter().copied();
                ways.find(|way| self.is_here(start, way))
            };
            let (asks, ends) = (one_of(ways_to_say(true)), one_of(ways_to_say(false)));
            let turned = self.turned(start);
            let (way, first) = match (asks, ends) {
                (Some(way), _) if turned == Turned::Not => (way, Some(true)),
                (_, Some(way)) if turned == Turned::Not => (way, Some(false)),
                (None, Some(_)) => continue,
                _ if turned == Turned::LetOff => match one_of(&ONLY_TO_END) {
                    Some(way) => (way, Some(false)),
                    None => continue,
                },
                (Some(way), _) => (way, None),
                _ => continue,
            };
            from = start + way.split(' ').count();
            found.push(Said {
                first,
                words: start..from,
            });
        }
        found
    }

    fn is_here(&self, start: usize, way: &str) -> bool {
        let mut meant = way.split(' ').enumerate();
        meant.all(|(n, meant)| {
            let word = self.words.get(start + n);
            word.is_some_and(|word| word.word == meant)
        })
    }

    /// What the words before `start` make of what comes there.
    fn turned(&self, start: usize) -> Turned {
        let before = self.words[..start].iter().rev().take(TURNED_BY);
        let before = before.take_while(|before| !before.ends_clause);
        let before: Vec<&str> = before.map(|before| &*before.word).collect();
        let has = |word: &str| before.contains(&word);
        let is_no = |word: &&str| {
            let no = ["dont", "not", "never", "no", "nobody", "without"];
            no.contains(word) || word.ends_with("n't")
        };
        if !before.iter().any(is_no) {
            return Turned::Not;
        }
        // "You don't have to", and not "why don't you" or "you didn't", which ask for more
        // of it.
        let is_let_off = ["don't", "dont", "needn't", "never"].into_iter().any(has)
            || has("no") && has("need")
            || has("not") && (has("do") || has("need"));
        match is_let_off && !has("why") {
            true => Turned::LetOff,
            false => Turned::Around,
        }
    }

    /// The words of the sentences that `words` are in.
    fn sentence(&self, words: &Range<usize>) -> Range<usize> {
        let ends = |word: &Word| word.ends_sentence;
        let first = self.words[..words.start].iter().rposition(ends);
        let last = self.words[words.end - 1..].iter().position(ends);
        let last = last.map_or(self.words.len(), |at| words.end + at);
        first.map_or(0, |at| at + 1)..last
    }

    /// The notes named in these words.
    fn numbers(&self, words: Range<usize>) -> Vec<i64> {
        let mut found = Vec::new();
        let mut is_list = false;
        for Word { word, .. } in &self.words[words] {
            let number = word.strip_prefix('#').unwrap_or(word).parse::<i64>().ok();
            match number {
                Some(number) if is_list || word.starts_with('#') => {
                    found.push(number);
                    is_list = true;
                }
                _ => is_list = matches!(&**word, "note" | "notes") || is_list && word == "and",
            }
        }
        found
    }

    fn ask(&self, first: bool, words: Range<usize>) -> Option<AskWords> {
        let (starts, ends) = (self.words.get(words.start)?, self.words.get(words.end - 1)?);
        Some(AskWords {
            first,
            at: starts.at.start..ends.at.end,
            about: self.numbers(self.sentence(&words)),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turned {
    Not,
    /// "You don't have to".
    LetOff,
    /// "You didn't".
    Around,
}

/// The fewest letters a quote has, or it is in every message there is. A script that puts
/// no space between words says as much with fewer.
const LEAST: usize = 6;
const LEAST_UNSPACED: usize = 3;

/// Where `text` has `quote`, letter by letter, from the start of a word to the end of one.
fn place_of(text: &str, quote: &str) -> Option<Range<usize>> {
    let text = letters(text);
    let quote: Vec<char> = letters(quote).into_iter().map(|(c, _)| c).collect();
    let size = quote.iter().filter(|c| **c != ' ').count();
    let least = match quote.iter().any(|c| is_unspaced(*c)) {
        true => LEAST_UNSPACED,
        false => LEAST,
    };
    if size < least {
        return None;
    }
    // Between these two a word begins or ends.
    let is_edge = |a: Option<char>, b: Option<char>| match (a, b) {
        (Some(a), Some(b)) => [a, b].into_iter().any(|c| c == ' ' || is_unspaced(c)),
        _ => true,
    };
    let at = |n: usize| text.get(n).map(|(c, _)| *c);
    let mut places = text.windows(quote.len()).enumerate();
    let (start, here) = places.find(|(start, here)| {
        let end = start + quote.len();
        here.iter().zip(&quote).all(|((c, _), meant)| c == meant)
            && is_edge(start.checked_sub(1).and_then(at), at(*start))
            && is_edge(at(end - 1), at(end))
    })?;
    debug_assert!(start < text.len());
    Some(here.first()?.1.start..here.last()?.1.end)
}

/// The letters and digits of `text`, small and without accents, each with where it is, and
/// one space for all that stands between two words.
fn letters(text: &str) -> Vec<(char, Range<usize>)> {
    let mut found: Vec<(char, Range<usize>)> = Vec::new();
    for (start, c) in text.char_indices() {
        let at = start..start + c.len_utf8();
        if c.is_alphanumeric() {
            found.extend(c.to_lowercase().map(|c| (plain(c), at.clone())));
        } else if !is_inside_a_word(c) && found.last().is_some_and(|(last, _)| *last != ' ') {
            found.push((' ', at));
        }
    }
    if found.last().is_some_and(|(last, _)| *last == ' ') {
        found.pop();
    }
    found
}

/// An apostrophe, which people leave out, or an accent that follows its letter.
fn is_inside_a_word(c: char) -> bool {
    matches!(
        c,
        '\'' | '`' | '\u{b4}' | '\u{2bc}' | '\u{2018}' | '\u{2019}' | '\u{300}'..='\u{36f}'
    )
}

/// Whether words of this script stand beside each other without a space: Thai, Lao,
/// Burmese, Khmer, Japanese and Chinese.
fn is_unspaced(c: char) -> bool {
    matches!(
        c,
        '\u{e00}'..='\u{eff}'
            | '\u{1000}'..='\u{109f}'
            | '\u{1780}'..='\u{17ff}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{3400}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{20000}'..='\u{3ffff}'
    )
}

/// A small letter without its accent. People leave them out when they type, and an agent
/// puts them back.
fn plain(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ё' => 'е',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said, each with the notes it names.
    fn says(text: &str) -> Vec<(bool, Vec<i64>)> {
        let all = asks_in(text).into_iter();
        all.map(|said| (said.first, said.about)).collect()
    }

    #[test]
    fn asking_to_be_asked_and_ending_that_are_different_words() {
        for text in [
            "ask me first",
            "Prices include tax. Ask  me\nFIRST before anyone changes this.",
            "Don't add it at checkout, and \"ask me first\" before anyone does.",
            "Don't touch the old one\nAsk me first about the new one",
            "Tests never run on the live database. Ask me before anyone changes this.",
            "Always check with me first.",
        ] {
            assert_eq!(says(text), [(true, vec![])], "{text}");
        }
        for text in [
            "you can stop asking me first",
            "OK. Stop asking me first!",
            "yes, and stop asking me about that",
            "you don\u{2019}t have to ask me first",
            "You don't need to ask me about this anymore.",
            "There is no need to ask me first.",
            "never ask me first",
            "No need to check with me on that.",
            "Do not ask me about #12 again",
        ] {
            let ends = says(text);
            assert!(matches!(&ends[..], [(false, _)]), "{text}: {ends:?}");
        }
        let both = "Ask me first about the tax. And stop asking me first about the rounding.";
        assert_eq!(says(both), [(true, vec![]), (false, vec![])]);
        for not in [
            "",
            "ask me",
            "task me first",
            "ask me firstly",
            "ask me about it first",
            "you are asking me first every time",
            "ask me about the total, then go on",
            "you didn't ask me before you deleted it",
            "why don't you ask me first",
            "Why did you not ask me first?",
            "nobody asks me, and nobody will ask me first",
            "don't stop asking me first",
        ] {
            assert_eq!(says(not), [], "{not}");
        }
    }

    #[test]
    fn a_sentence_is_about_the_notes_it_names() {
        for (text, about) in [
            ("Ask me first about #12.", vec![12]),
            ("ask me first about notes 12 and 13", vec![12, 13]),
            ("#12, #13 and #14: ask me first", vec![12, 13, 14]),
            (
                "Fixed in #9. Ask me first about note 12, please. See #7",
                vec![12],
            ),
            (
                "There are 3 rules. Ask me first about all 3 of them.",
                vec![],
            ),
        ] {
            assert_eq!(says(text), [(true, about)], "{text}");
        }
    }

    #[test]
    fn a_note_named_right_behind_the_words_needs_no_agent() {
        for (text, about) in [
            ("Ask me first about #12.", vec![(12, true)]),
            (
                "ask me first about notes 12 and 13",
                vec![(12, true), (13, true)],
            ),
            (
                "You don't have to ask me about #12 anymore",
                vec![(12, false)],
            ),
            (
                "Stop asking me about note 9. Ask me first about #10.",
                vec![(9, false), (10, true)],
            ),
            ("Merge #12, but ask me first", vec![]),
            ("Ask me first before anyone changes #12", vec![]),
            ("ask me first about the 12 prices in #9", vec![]),
            ("Why did nobody ask me first about #12?", vec![]),
        ] {
            assert_eq!(asks_about(text), about, "{text}");
        }
    }

    #[test]
    fn only_words_crag_knows_end_it() {
        for text in [
            "stop asking me about that",
            "You don't have to ask me anymore",
        ] {
            assert!(ends_asking(text), "{text}");
        }
        let both = "Ask me first about #2, and stop asking me about #3";
        for text in ["ask me first", "nu ma mai intreba", "looks good", "", both] {
            assert!(!ends_asking(text), "{text}");
        }
    }

    /// The part of the message a quote is found at.
    fn found<'a>(text: &'a str, quote: &str) -> Option<&'a str> {
        let ends = quoted_in(text, quote, false).map(|said| said.at);
        let asks = quoted_in(text, quote, true).map(|said| said.at);
        assert_eq!(asks, ends, "crag knows neither: {text}");
        asks.map(|at| &text[at])
    }

    #[test]
    fn whatever_a_person_wrote_is_found_in_any_language() {
        for (text, quote, at) in [
            (
                "Refunds take 30 days.  Run it by me\nbefore you touch that!",
                "Run it by me before you touch that",
                "Run it by me\nbefore you touch that",
            ),
            (
                "Testele nu ruleaza pe baza live. Intreaba-ma inainte sa schimbi asta.",
                "Întreabă-mă înainte să schimbi asta.",
                "Intreaba-ma inainte sa schimbi asta",
            ),
            (
                "Preise sind mit Steuer. Frag mich, bevor du das änderst",
                "„Frag mich, bevor du das änderst“",
                "Frag mich, bevor du das änderst",
            ),
            ("测试不要用生产数据库，先问我再改。", "先问我", "先问我"),
            (
                "本番DBでテストしない。変える前に聞いて",
                "変える前に聞いて",
                "変える前に聞いて",
            ),
            (
                "Сначала спроси меня, потом меняй",
                "сначала спроси меня",
                "Сначала спроси меня",
            ),
            (
                "dont touch it w/o my ok",
                "Don\u{2019}t touch it w/o my OK",
                "dont touch it w/o my ok",
            ),
            ("Pregu\u{301}ntame antes", "Pregúntame", "Pregu\u{301}ntame"),
        ] {
            assert_eq!(found(text, quote), Some(at), "{text}");
        }
    }

    #[test]
    fn what_nobody_wrote_or_everybody_writes_is_no_quote() {
        let text = "Refunds take 30 days. Run it by me before you touch that.";
        for quote in [
            "",
            "...",
            "it by",
            "Refund",
            "un it by me before",
            "Run it by them before you touch that",
            "Always run it by me",
        ] {
            assert_eq!(found(text, quote), None, "{quote}");
        }
        assert_eq!(found("先问我", "先问"), None);
    }

    /// The agent did not understand it, and crag does.
    #[test]
    fn a_quote_that_crag_knows_to_mean_something_else_is_none() {
        for (text, quote) in [
            ("Don't ask me first, just save it.", "ask me first"),
            ("You didn't ask me before you deleted it", "ask me before"),
            ("Fine. Stop asking me about the tax", "about the tax"),
        ] {
            assert_eq!(quoted_in(text, quote, true), None, "{text}");
        }
        for (text, quote) in [
            ("Ask me first about the tax.", "about the tax"),
            ("You didn't ask me before you deleted it", "you deleted it"),
        ] {
            assert_eq!(quoted_in(text, quote, false), None, "{text}");
        }
        // The sentence beside it is another matter.
        let both = "Run it by me before you change #7. You don't have to ask me about #8.";
        let said = quoted_in(both, "run it by me before you change #7", true).unwrap();
        assert_eq!((said.first, said.about), (true, vec![7]));
        assert_eq!(quoted_in(both, "ask me about #8", true), None);
        let said = quoted_in(both, "you don't have to ask me about #8", false).unwrap();
        assert_eq!((said.first, said.about), (false, vec![8]));
    }
}
