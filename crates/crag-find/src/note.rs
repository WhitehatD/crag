//! What a note is found by: its own words, and the word pieces a question
//! about it would use.

use crate::{lists::Doc, sentences, wordpiece, words, Encoder, LONGEST};

/// A note as it is read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Note<'a> {
    pub number: u32,
    /// When it was saved, in seconds since 1970.
    pub saved_at: u32,
    /// The caller's number of its project; 0 is none.
    pub project: u16,
    pub subject: &'a str,
    pub headline: &'a str,
    pub tags: &'a str,
    /// What the note says, on one line.
    pub body: &'a str,
}

impl Note<'_> {
    /// All it says as one text, as [`vectors`](crate::vectors) reads it.
    pub fn whole(&self) -> String {
        [self.subject, self.headline, self.tags, self.body].join("\n")
    }
}

/// The heaviest pieces kept of one sentence.
const OF_A_SENTENCE: usize = 64;

/// What a text's own pieces weigh, of 255: in its headline, and in its body.
/// A stand-in for the encoder's weights until it has read the text; after
/// that they count half, so that no word the text holds is ever lost.
const OWN: [u8; 2] = [150, 105];

/// The word pieces `body` is found by, each with a weight of 1 to 255, in
/// order of id. Without an encoder they are the text's own.
pub fn pieces_of(headline: &str, body: &str, encoder: Option<&Encoder>) -> Vec<(u32, u8)> {
    let mut best = vec![0u8; wordpiece::PIECES];
    let mut put = |piece: u16, weight: u8| {
        let b = &mut best[usize::from(piece)];
        if wordpiece::weight(piece) > 0 {
            *b = weight.max(*b);
        }
    };
    let [head, rest] = OWN.map(|w| if encoder.is_some() { w / 2 } else { w });
    for p in wordpiece::pieces(headline, LONGEST) {
        put(p, head);
    }
    for (a, b) in sentences::split(body) {
        for p in wordpiece::pieces(&body[a..b], 512) {
            put(p, rest);
        }
        if let Some(e) = encoder {
            for (p, w) in e.pieces(&sentences::under(headline, &body[a..b]), OF_A_SENTENCE) {
                put(p, w);
            }
        }
    }
    let found = best.iter().enumerate().filter(|(_, w)| **w > 0);
    found.map(|(p, w)| (p as u32, *w)).collect()
}

impl Doc {
    /// `note` as the index keeps it. Without an encoder it is found by its own
    /// words and pieces alone.
    pub fn of(note: &Note, encoder: Option<&Encoder>) -> Doc {
        // Each word with where it was: in the body, or in what labels the note.
        let mut at: Vec<(u32, bool)> = Vec::new();
        words::each(note.body, |w, _, _| at.push((w, false)));
        let body = at.len();
        for label in [note.subject, note.headline, note.tags] {
            words::each(label, |w, _, _| at.push((w, true)));
        }
        let label = at.len() - body;
        at.sort_unstable();
        let mut terms = pieces_of(note.headline, note.body, encoder);
        for same in at.chunk_by(|a, b| a.0 == b.0) {
            let labels = same.iter().filter(|x| x.1).count();
            terms.push((same[0].0, times(same.len() - labels, labels)));
        }
        Doc {
            number: note.number,
            saved_at: note.saved_at,
            project: note.project,
            body: body.min(usize::from(u16::MAX)) as u16,
            label: label.min(usize::from(u16::MAX)) as u16,
            terms,
        }
    }
}

/// How often a word is in the body and in the label, up to fifteen, in a byte.
fn times(body: usize, label: usize) -> u8 {
    (body.min(15) << 4 | label.min(15)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: Note = Note {
        number: 7,
        saved_at: 1_790_000_000,
        project: 3,
        subject: "ports.kettle",
        headline: "The kettle database moved",
        tags: "ops",
        body: "The kettle database listens on port 5433. The kettle was moved because port 5432 was taken.",
    };

    #[test]
    fn a_word_counts_in_the_body_and_in_the_label() {
        let d = Doc::of(&NOTE, None);
        assert_eq!(
            (d.number, d.project, d.body, d.label),
            (7, 3, 16, 7),
            "{d:?}"
        );
        let of = |w: &str| {
            let n = words::query(w)[0];
            d.terms.iter().find(|t| t.0 == n).map(|t| t.1)
        };
        assert_eq!(of("kettle"), Some(times(2, 2)));
        assert_eq!(of("ports"), Some(times(2, 1)));
        assert_eq!(of("taken"), Some(times(1, 0)));
        assert_eq!(of("ops"), Some(times(0, 1)));
        assert_eq!(of("teapot"), None);
        assert_eq!(times(400, 16), 0xff);
        assert!(d.terms.windows(2).all(|w| w[0].0 < w[1].0), "in order");
    }

    #[test]
    fn the_encoder_adds_what_a_question_would_say_and_drops_no_word() {
        let e = Encoder::open();
        let (own, read) = (Doc::of(&NOTE, None), Doc::of(&NOTE, Some(&e)));
        let has = |d: &Doc, id: u32| d.terms.iter().any(|t| t.0 == id);
        assert!(own.terms.iter().all(|t| has(&read, t.0)));
        assert!(read.terms.len() > own.terms.len() + 10);
    }

    #[test]
    fn an_empty_note_is_a_note() {
        let d = Doc::of(&Note::default(), Some(&Encoder::open()));
        assert_eq!((d.body, d.label, d.terms.len()), (0, 0, 0));
    }
}
