//! What of a note is shown: the sentence that answers the query
//! ([`crag_find::sentences::nearest`]), with the whole sentences around it,
//! instead of how the note opens.
//!
//! This picks which part of a note to show. It never decides whether a note is
//! delivered, how it relates to another, or whether it is current.

use crate::words::{clip, one_line};
use crag_find::sentences::{nearest, split};

/// A note's story on one line, without its refs lines (those are the old
/// spelling of what `refs` now carries).
pub fn flat_body(content: &str) -> String {
    let body: Vec<&str> = content
        .lines()
        .filter(|l| crate::refs::body_of(l).is_none())
        .collect();
    one_line(&body.join(" "))
}

/// At most about `n` characters of the note `content`: the sentence that has
/// the most of `query` and those around it, or how the note opens when no
/// sentence has any of it.
pub fn answering(content: &str, query: &str, n: usize) -> String {
    let flat = flat_body(content);
    match nearest(&flat, query) {
        Some((start, end)) => sentences_around(&flat, start, end, n),
        None => clip(&flat, n),
    }
}

/// `flat` around the span `[start, end)`: the whole of that sentence, widened
/// to `n` characters on both sides at word boundaries, `...` marking each side
/// cut.
fn window_at(flat: &str, start: usize, end: usize, n: usize) -> String {
    if flat.chars().count() <= n {
        return flat.to_string();
    }
    let (start, end) = (start.min(flat.len()), end.min(flat.len()));
    let len = flat[start..end].chars().count();
    let spare = n.saturating_sub(len);
    let before = spare / 2;
    let mut from = start;
    for _ in 0..before {
        match flat[..from].char_indices().next_back() {
            Some((i, _)) => from = i,
            None => break,
        }
    }
    // Snap to a word start.
    if from > 0 {
        from = flat[from..].find(' ').map_or(from, |i| from + i + 1);
        from = from.min(start);
    }
    let mut to = end;
    let after = n.saturating_sub(flat[from..end].chars().count());
    for ch in flat[end..].chars().take(after) {
        to += ch.len_utf8();
    }
    if to < flat.len() {
        to = flat[..to].rfind(' ').map_or(to, |i| i.max(end));
    }
    let mut out = String::new();
    if from > 0 {
        out.push_str("...");
    }
    out.push_str(flat[from..to].trim());
    if to < flat.len() {
        out.push_str("...");
    }
    out
}

/// The sentence at `start..end` of `flat` and the whole sentences around it,
/// the next first, while they fit in `n` characters: a fragment that starts
/// and ends where its sentences do. A sentence longer than `n` alone is
/// windowed ([`window_at`]).
fn sentences_around(flat: &str, start: usize, end: usize, n: usize) -> String {
    if flat.chars().count() <= n {
        return flat.to_string();
    }
    let spans = split(flat);
    let Some(at) = spans.iter().position(|&(s, e)| s <= start && end <= e) else {
        return window_at(flat, start, end, n);
    };
    let len = |i: usize, j: usize| flat[spans[i].0..spans[j].1].chars().count();
    if len(at, at) > n {
        return window_at(flat, start, end, n);
    }
    let (mut i, mut j) = (at, at);
    loop {
        if j + 1 < spans.len() && len(i, j + 1) <= n {
            j += 1;
        } else if i > 0 && len(i - 1, j) <= n {
            i -= 1;
        } else {
            break;
        }
    }
    let mut out = String::new();
    if i > 0 {
        out.push_str("...");
    }
    out.push_str(flat[spans[i].0..spans[j].1].trim());
    if spans[j].1 < flat.len() {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fragment_is_whole_sentences_around_the_one_found() {
        let flat = "The deploy script moved to the ops repo last spring. The API listens on port 9240 since the proxy move. Restarts go through the scheduled task, never by hand. Logs rotate weekly on Sundays at midnight.";
        let at = flat.find("The API").unwrap();
        let end = flat.find("move.").unwrap() + 5;
        let got = sentences_around(flat, at, end, 110);
        assert_eq!(got, "...The API listens on port 9240 since the proxy move. Restarts go through the scheduled task, never by hand....");
        assert_eq!(sentences_around("short", 0, 5, 100), "short");
    }

    #[test]
    fn a_note_answers_with_the_sentence_asked_for_or_with_how_it_opens() {
        let note = "The deploy script moved to the ops repo last spring.\nThe API listens on port 9240 since the proxy move.\nRestarts go through the scheduled task, never by hand.\nrefs: none";
        let got = answering(note, "which port is it listening on?", 60);
        assert_eq!(
            got,
            "...The API listens on port 9240 since the proxy move...."
        );
        assert_eq!(
            answering(note, "zebra", 30),
            "The deploy script moved to..."
        );
        assert!(!answering(note, "zebra", 900).contains("refs"));
    }

    #[test]
    fn the_window_is_the_whole_sentence_with_its_neighbours_cut_at_words() {
        let a =
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron. ";
        let verdict = "The operator approved the wide hallway blend and rejected the stock blend. ";
        let flat = format!("{}{}{}", a.repeat(4), verdict, a.repeat(4));
        let start = flat.find("The operator").unwrap();
        let end = start + verdict.trim_end().len();
        let w = window_at(&flat, start, end, 160);
        assert!(w.starts_with("...") && w.ends_with("..."), "{w}");
        assert!(
            w.contains("approved the wide hallway blend and rejected the stock blend."),
            "{w}"
        );
        assert!(w.chars().count() <= 170, "{}", w.chars().count());
    }

    #[test]
    fn a_short_note_is_shown_whole() {
        assert_eq!(window_at("one short note", 0, 3, 100), "one short note");
    }
}
