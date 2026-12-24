//! Which notes a question is about.
//!
//! Every note gets a few numbers, [`SIGNS`] of them, each saying one thing:
//! how much of the question's words it has, how much of its word pieces, how
//! old it is, whether it is of the project asked from. Its score is what they
//! add up to, each times its [weight](WEIGHTS). A note that has no word of what
//! is asked, nor a piece of one, is not found; beyond that there is no score below
//! which one is left out. Which ones still stand, and how many are shown, is for
//! the caller. What is said to somebody who asked for no note is weighed in
//! [`unasked`](crate::unasked).

use crate::{lists, maths::ln_1p, wordpiece, words, Doc, HEAVIEST};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};

/// A question, and where it is asked from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ask<'a> {
    pub prompt: &'a str,
    /// The prompt with the reply before it, which often says what it is about.
    pub with_reply: Option<&'a str>,
    /// What the session has been doing: files touched, things searched for.
    pub record: Option<&'a str>,
    /// The numbers of the projects asked from.
    pub here: &'a [u16],
    /// The numbers of projects nobody knows a folder for. Nobody can work in one, so a
    /// note filed under such a name counts as one of no project.
    pub nowhere: &'a [u16],
    /// The time, in seconds since 1970.
    pub now: u32,
    /// The first and the last second of each stretch of time the question names
    /// ([`crate::when::days`]).
    pub during: &'a [(u32, u32)],
}

/// Every note there is: the facts of each part, and the notes in no part yet.
/// A place that holds number 0 holds no note (any more): it is as if it were not
/// there, whatever lists still name it.
#[derive(Debug, Clone, Copy)]
pub struct Index<'a> {
    pub parts: &'a [&'a [u8]],
    pub new: &'a [&'a [u8]],
}

/// How many signs a note is judged by.
pub const SIGNS: usize = 11;

/// Each of the prompt, and of the prompt with the reply.
const LABELS: [usize; 2] = [0, 2];
pub(crate) const WORDS: [usize; 2] = [1, 3];
const RECORD: usize = 4;
pub(crate) const AGE: usize = 5;
const HERE: usize = 6;
const NOWHERE: usize = 7;
/// Of the prompt, of the prompt with the reply, and of the record.
const PIECES: usize = 8;

/// What each sign is worth, fitted by `tools/encoder/fit.py` on the real
/// prompts of a ledger, where the right note is the one the agent then used.
pub const WEIGHTS: [f32; SIGNS] = [
    0.698,  // the share of the prompt's words that are in the note's label
    0.947,  // the prompt's words, rare ones for more, and how often they are there
    1.369,  // both again of the prompt with the reply
    0.053,  //
    0.454,  // the share of the words of the session's record
    -0.763, // age
    1.624,  // of a project asked from
    0.713,  // of no project
    2.838,  // the share of the prompt's word pieces
    7.667,  // of those of the prompt with the reply
    1.515,  // of those of the record
];

/// How near a note is in what it means to the prompt, and to what came before
/// it: two cosines of [`vectors`](crate::vectors).
pub type Near = [f32; 2];

/// What everything is worth where it is known how near the notes are: the signs,
/// weighed anew since the word pieces say in part the same, and the two of [`Near`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    pub signs: [f32; SIGNS],
    pub near: Near,
}

/// How near to the prompt, and to the prompt with the reply before it, both read
/// to [`TOGETHER`](crate::vectors::TOGETHER). Fitted like [`WEIGHTS`], on 184
/// of those prompts and the 109 searches agents made after them.
pub const TOGETHER: Weights = Weights {
    signs: [
        0.614, 0.726, 0.775, 0.078, 1.179, -0.71, 1.516, 0.287, 2.385, 3.613, 0.121,
    ],
    near: [3.23, 9.55],
};

/// How near to the prompt, and to the reply alone, which can be read before the
/// prompt comes. Fitted on the same.
pub const AHEAD: Weights = Weights {
    signs: [
        0.644, 0.94, 0.635, 0.101, 0.477, -0.693, 1.422, 0.184, 1.059, 1.114, 0.287,
    ],
    near: [8.08, 5.18],
};

/// What the place of an older note is worth less to the newest on its subject,
/// which is shown for it ([`best`]): it was the older one's words that were
/// asked for. Fitted with the weights.
pub const FOLLOWED: f32 = 1.0;

/// What it is worth to be of the time the question names, when nothing else is.
/// The more there is of that time, the less it says, as with a word that many
/// have. Not fitted: hardly any real prompt names a day.
pub const DATED: f32 = 3.0;

/// What a question finds in every note.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub numbers: Vec<u32>,
    pub signs: Vec<[f32; SIGNS]>,
    /// Whether the note has any word of what is asked, or any piece of one.
    pub shares: Vec<bool>,
}

/// A word counts for less each further time a note has it, ...
const AGAIN: f32 = 1.2;
/// ... less in a longer note, ...
const LONG: f32 = 0.75;
/// ... and three times in what labels the note.
const LABEL: f32 = 3.0;

/// A word or piece, and what it weighs in each of the three questions: the
/// prompt, the prompt with the reply, the record.
type Term = (u32, [f32; 3]);

fn terms(asked: [Option<&str>; 3], of: impl Fn(&str) -> Vec<(u32, f32)>) -> Vec<Term> {
    let mut out: Vec<Term> = Vec::new();
    for (k, q) in asked.iter().enumerate() {
        for (term, w) in q.map(&of).unwrap_or_default() {
            match out.iter_mut().find(|t| t.0 == term) {
                Some(t) => t.1[k] = w,
                None => {
                    let mut by = [0.0; 3];
                    by[k] = w;
                    out.push((term, by));
                }
            }
        }
    }
    out
}

/// What the notes in no part weigh for the terms asked for: the term, the note's
/// place among them, and the weight, in that order.
pub(crate) fn waiting(new: &[&[u8]], asked: impl Iterator<Item = u32>) -> Vec<(u32, u32, u8)> {
    let mut asked: Vec<u32> = asked.collect();
    asked.sort_unstable();
    let mut out = Vec::new();
    for (i, note) in new.iter().enumerate() {
        let has = lists::terms(note).filter(|t| asked.binary_search(&t.0).is_ok());
        out.extend(has.map(|(term, w)| (term, i as u32, w)));
    }
    out.sort_unstable();
    out
}

/// The notes of `index` that `term` is in, each with what it weighs there.
/// `empty` are the places that hold no note, and `waiting` is what the notes in no
/// part have ([`waiting`]).
pub(crate) fn holders<E>(
    index: &Index,
    empty: &[bool],
    waiting: &[(u32, u32, u8)],
    term: u32,
    lists: &mut impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
    out: &mut Vec<(u32, u8)>,
) -> Result<(), E> {
    out.clear();
    let mut base = 0;
    for (i, facts) in index.parts.iter().enumerate() {
        let n = facts.len() / lists::FACTS;
        lists(i, term, &mut |list| {
            lists::each(list, |place, w| {
                if place < n {
                    out.push(((base + place) as u32, w));
                }
            })
        })?;
        base += n;
    }
    let from = waiting.partition_point(|w| w.0 < term);
    let its = waiting[from..].iter().take_while(|w| w.0 == term);
    out.extend(its.map(|&(_, i, w)| (base as u32 + i, w)));
    if !empty.is_empty() {
        out.retain(|&(i, _)| !empty[i as usize]);
    }
    Ok(())
}

/// What each sign says of each note. `lists(part, term, read)` hands `read`
/// the list of `term` in the part of that place in `index`, if it has one.
pub fn signs<E>(
    ask: &Ask,
    index: &Index,
    mut lists: impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
) -> Result<Found, E> {
    let of_parts = index.parts.iter().flat_map(|p| p.as_chunks().0);
    // A note cut too short to be one keeps its place, as number 0.
    let of_new = index
        .new
        .iter()
        .map(|n| n.first_chunk().unwrap_or(&[0; lists::FACTS]));
    let notes: Vec<Doc> = of_parts.chain(of_new).map(Doc::of_facts).collect();
    let mut out = Found {
        numbers: notes.iter().map(|d| d.number).collect(),
        signs: notes.iter().map(|d| standing(d, ask)).collect(),
        shares: vec![false; notes.len()],
    };
    let asked = [
        Some(ask.prompt),
        Some(ask.with_reply.unwrap_or(ask.prompt)),
        ask.record,
    ];
    let mut found = Vec::new();
    let empty: Vec<bool> = notes.iter().map(|d| d.number == 0).collect();
    let there = notes.len() - empty.iter().filter(|e| **e).count();
    let empty = if there < notes.len() { empty } else { vec![] };

    // Words, as BM25 weighs them. Lengths are added as whole numbers, so that
    // the average is the same whatever order the notes are in.
    let n = there as f32;
    let mean = |of: fn(&Doc) -> u16| {
        let notes = notes.iter().filter(|d| d.number != 0);
        let all: u64 = notes.map(|d| u64::from(of(d))).sum();
        (all as f32 / n.max(1.0)).max(1.0)
    };
    let (body, label) = (mean(|d| d.body), mean(|d| d.label));
    let by_length: Vec<[f32; 2]> = notes
        .iter()
        .map(|d| {
            [
                1.0 / (1.0 - LONG + LONG * f32::from(d.body) / body),
                LABEL / (1.0 - LONG + LONG * f32::from(d.label) / label),
            ]
        })
        .collect();
    let mut all = [0f32; 3];
    let each_word =
        |q: &str| -> Vec<(u32, f32)> { words::query(q).into_iter().map(|w| (w, 1.0)).collect() };
    // Word pieces, each question's as a share of all it asks for.
    let each_piece = |q: &str| -> Vec<(u32, f32)> {
        let q = wordpiece::query(q);
        let all: f32 = q.iter().fold(0.0, |a, x| a + f32::from(x.1));
        let by = HEAVIEST / (255.0 * all.max(1.0));
        q.into_iter()
            .map(|(p, w)| (u32::from(p), f32::from(w) * by))
            .collect()
    };
    let (asked_words, asked_pieces) = (terms(asked, each_word), terms(asked, each_piece));
    let all_asked = asked_words.iter().chain(&asked_pieces).map(|t| t.0);
    let waiting = waiting(index.new, all_asked);
    for (word, by) in asked_words {
        holders(index, &empty, &waiting, word, &mut lists, &mut found)?;
        let has = found.len() as f32;
        let rare = ln_1p((n - has + 0.5) / (has + 0.5));
        for (a, b) in all.iter_mut().zip(by) {
            *a += b * rare;
        }
        for &(i, times) in &found {
            let i = i as usize;
            let often =
                f32::from(times >> 4) * by_length[i][0] + f32::from(times & 15) * by_length[i][1];
            let worth = often * (AGAIN + 1.0) / (often + AGAIN) * rare;
            out.shares[i] = true;
            let s = &mut out.signs[i];
            for k in 0..2 {
                s[WORDS[k]] += by[k] * worth;
                if times & 15 > 0 {
                    s[LABELS[k]] += by[k] * rare;
                }
            }
            s[RECORD] += by[2] * worth;
        }
    }
    // The words of a prompt are not taken as a share of all it has: a long one
    // tells more. Tenths keep this sign as large as the others.
    let part = all.map(|a| 1.0 / a.max(1e-9));
    for s in &mut out.signs {
        for k in 0..2 {
            s[WORDS[k]] /= 10.0;
            s[LABELS[k]] *= part[k];
        }
        s[RECORD] *= part[2] / (AGAIN + 1.0);
    }

    let marks: Vec<u32> = asked
        .iter()
        .flat_map(|q| wordpiece::marks(q.unwrap_or_default()))
        .map(u32::from)
        .collect();

    for (piece, by) in asked_pieces {
        holders(index, &empty, &waiting, piece, &mut lists, &mut found)?;
        let mark = marks.contains(&piece);
        for &(i, w) in &found {
            let (i, w) = (i as usize, f32::from(w));
            out.shares[i] |= !mark;
            let s = &mut out.signs[i];
            s[PIECES] += by[0] * w;
            s[PIECES + 1] += by[1] * w;
            s[PIECES + 2] += by[2] * w;
        }
    }
    Ok(out)
}

/// Which notes are of the time the question names, and what that is worth.
fn dated(ask: &Ask, index: &Index) -> (Vec<bool>, f32) {
    if ask.during.is_empty() {
        return (Vec::new(), 0.0);
    }
    let of_parts = index.parts.iter().flat_map(|p| p.as_chunks().0);
    let of_new = index
        .new
        .iter()
        .map(|n| n.first_chunk().unwrap_or(&[0; lists::FACTS]));
    let (mut then, mut there, mut have) = (Vec::new(), 0, 0);
    for d in of_parts.chain(of_new).map(Doc::of_facts) {
        let is = d.number != 0
            && ask
                .during
                .iter()
                .any(|(from, to)| (*from..=*to).contains(&d.saved_at));
        there += usize::from(d.number != 0);
        have += usize::from(is);
        then.push(is);
    }
    let rare = |have: f32| ln_1p((there as f32 - have + 0.5).max(0.0) / (have + 0.5));
    (then, DATED * rare(have as f32) / rare(1.0).max(1e-9))
}

/// What is known of a note whatever is asked.
fn standing(d: &Doc, ask: &Ask) -> [f32; SIGNS] {
    let mut s = [0.0; SIGNS];
    // A clock that is wrong can make a note seem to come from the future; it
    // is then as if saved now.
    s[AGE] = ln_1p(ask.now.saturating_sub(d.saved_at) as f32 / 86_400.0);
    s[HERE] = f32::from(u8::from(d.project != 0 && ask.here.contains(&d.project)));
    let is_nowhere = d.project == 0 || (s[HERE] == 0.0 && ask.nowhere.contains(&d.project));
    s[NOWHERE] = f32::from(u8::from(is_nowhere));
    s
}

/// Every note found, with its score, best first, and the newer of two that
/// score the same. A question finds thousands and a few are looked at, so each is
/// put in its place only when it is asked for.
#[derive(Debug, Clone, Default)]
pub struct Ranked(BinaryHeap<Place>);

#[derive(Debug, Clone, Copy)]
struct Place(f32, u32);

impl Ord for Place {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
    }
}

impl PartialOrd for Place {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Place {}

impl Iterator for Ranked {
    type Item = (u32, f32);

    fn next(&mut self) -> Option<(u32, f32)> {
        self.0.pop().map(|Place(score, number)| (number, score))
    }
}

/// Rank them. `lists` is as in [`signs`].
pub fn rank<E>(
    ask: &Ask,
    index: &Index,
    lists: impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
) -> Result<Ranked, E> {
    let found = signs(ask, index, lists)?;
    Ok(ranked(ask, index, &found, &WEIGHTS, |_| 0.0))
}

/// Rank them by what they mean as well: `near` says of a note, by its number,
/// how near it is, and `weights` what that is worth. One it does not know yet is
/// taken to be as near as the others are on average; when it knows none, this is
/// [`rank`]. What is found stays the same, only the order changes: on the prompts
/// it was fitted on, a note that has no word of what is asked, nor a piece of one,
/// was never the right one, however near.
pub fn rank_near<E>(
    ask: &Ask,
    index: &Index,
    lists: impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
    near: impl Fn(u32) -> Option<Near>,
    weights: &Weights,
) -> Result<Ranked, E> {
    let found = signs(ask, index, lists)?;
    let near: Vec<Option<Near>> = found.numbers.iter().map(|n| near(*n)).collect();
    let known = near.iter().flatten().count();
    if known == 0 {
        return Ok(ranked(ask, index, &found, &WEIGHTS, |_| 0.0));
    }
    // Added as whole numbers, so that it is the same whatever order they are in.
    const STEPS: f32 = 65_536.0;
    let whole = |k: usize| near.iter().flatten().map(move |n| (n[k] * STEPS) as i64);
    let usual = [0, 1].map(|k| whole(k).sum::<i64>() as f32 / known as f32 / STEPS);
    let worth = |i: usize| {
        let [prompt, before] = near[i].unwrap_or(usual);
        prompt * weights.near[0] + before * weights.near[1]
    };
    Ok(ranked(ask, index, &found, &weights.signs, worth))
}

/// The notes of `found` with their scores: what their signs are worth, and
/// what `more` says of the note in that place.
pub(crate) fn ranked(
    ask: &Ask,
    index: &Index,
    found: &Found,
    weights: &[f32; SIGNS],
    more: impl Fn(usize) -> f32,
) -> Ranked {
    let score = |s: &[f32; SIGNS]| s.iter().zip(weights).fold(0.0, |a, (s, w)| a + s * w);
    let (then, worth) = dated(ask, index);
    let then = |i: usize| then.get(i) == Some(&true);
    let all = found
        .numbers
        .iter()
        .zip(&found.signs)
        .zip(&found.shares)
        .enumerate()
        .filter(|(i, ((n, _), shares))| **n != 0 && (**shares || then(*i)))
        .map(|(i, ((n, s), _))| {
            let then = if then(i) { worth } else { 0.0 };
            Place(score(s) + more(i) + then, *n)
        });
    // Made a heap at once, which takes less than adding one after another.
    Ranked(BinaryHeap::from(all.collect::<Vec<_>>()))
}

/// A note to show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    pub number: u32,
    pub score: f32,
    /// The older note of its subject that was found before it, if one was.
    pub stands_for: Option<u32>,
}

/// The best `most` of the notes [`rank`] found, each once. `current` says which
/// note answers for one: itself, the newest on its subject, or none when it no
/// longer stands. The newest is shown where its own words put it, or where the
/// older note's put that one less [`FOLLOWED`], whichever is higher.
pub fn best<E>(
    ranked: impl IntoIterator<Item = (u32, f32)>,
    most: usize,
    current: impl FnMut(u32) -> Result<Option<u32>, E>,
) -> Result<Vec<Shown>, E> {
    best_less(FOLLOWED, ranked, most, current)
}

/// [`best`], with what the older note's place is worth `less`.
pub(crate) fn best_less<E>(
    less: f32,
    ranked: impl IntoIterator<Item = (u32, f32)>,
    most: usize,
    mut current: impl FnMut(u32) -> Result<Option<u32>, E>,
) -> Result<Vec<Shown>, E> {
    let mut out: Vec<Shown> = Vec::new();
    let mut ranked = ranked.into_iter().peekable();
    // Those that stand for an older one and wait for their place. Each comes
    // after the one before it, since the older ones came in order.
    let mut wait: VecDeque<Shown> = VecDeque::new();
    while out.len() < most {
        let waited = match (wait.front(), ranked.peek()) {
            (Some(w), Some(r)) => w.score > r.1,
            (w, _) => w.is_some(),
        };
        let next = if waited {
            wait.pop_front()
        } else {
            let Some((number, score)) = ranked.next() else {
                break;
            };
            match current(number)? {
                Some(newest) if newest != number => {
                    wait.push_back(Shown {
                        number: newest,
                        score: score - less,
                        stands_for: Some(number),
                    });
                    None
                }
                found => found.map(|_| Shown {
                    number,
                    score,
                    stands_for: wait
                        .iter()
                        .find(|w| w.number == number)
                        .and_then(|w| w.stands_for),
                }),
            }
        };
        if let Some(next) = next.filter(|n| out.iter().all(|o| o.number != n.number)) {
            out.push(next);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lists::part, Note};
    use std::convert::Infallible;

    const NOW: u32 = 1_790_000_000;
    const DAY: u32 = 86_400;

    fn doc(number: u32, days: u32, project: u16, headline: &str, body: &str) -> Doc {
        Doc::of(
            &Note {
                number,
                saved_at: NOW - days * DAY,
                project,
                headline,
                body,
                ..Default::default()
            },
            None,
        )
    }

    fn notes() -> Vec<Doc> {
        vec![
            doc(1, 9, 1, "Kettle port", "The kettle listens on port 5433."),
            doc(2, 8, 1, "Teapot colour", "The teapot is green, as agreed."),
            doc(3, 7, 2, "Kettle port", "The kettle listens on port 5433."),
            doc(
                4,
                6,
                0,
                "Release day",
                "We release on Tuesday, never on Friday.",
            ),
            doc(
                5,
                5,
                1,
                "Backups",
                "A copy is made each night of the kettle's data.",
            ),
        ]
    }

    /// `docs` with the first `folded` of them in parts of `size`.
    fn ask_of(docs: &[Doc], folded: usize, size: usize, ask: &Ask) -> Vec<(u32, f32)> {
        let parts: Vec<_> = docs[..folded].chunks(size.max(1)).map(part).collect();
        let facts: Vec<&[u8]> = parts.iter().map(|p| p.facts.as_slice()).collect();
        let bytes: Vec<Vec<u8>> = docs[folded..].iter().map(Doc::to_bytes).collect();
        let new: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        let index = Index {
            parts: &facts,
            new: &new,
        };
        rank(ask, &index, |i, term, read| {
            if let Ok(at) = parts[i].lists.binary_search_by_key(&term, |l| l.0) {
                read(&parts[i].lists[at].1);
            }
            Ok::<_, Infallible>(())
        })
        .unwrap()
        .collect()
    }

    #[test]
    fn a_note_with_the_words_asked_for_comes_first_and_the_project_decides_between_two() {
        let ask = |here| Ask {
            prompt: "which port does the kettle use?",
            here,
            now: NOW,
            ..Default::default()
        };
        let first = |here| ask_of(&notes(), 0, 0, &ask(here))[0].0;
        assert_eq!(first(&[1]), 1);
        assert_eq!(first(&[2]), 3);
        assert_eq!(first(&[]), 3, "of two that say the same, the newer");
    }

    #[test]
    fn a_note_that_shares_nothing_with_the_question_is_not_found() {
        let ask = |prompt| Ask {
            prompt,
            here: &[1],
            now: NOW,
            ..Default::default()
        };
        let found = |prompt| -> Vec<u32> {
            let got = ask_of(&notes(), 3, 2, &ask(prompt));
            got.into_iter().map(|x| x.0).collect()
        };
        assert_eq!(found("teapot"), [2]);
        assert!(found("zebra").is_empty());
        assert!(found("zebra, giraffe").is_empty(), "a comma is no word");
        assert!(found("").is_empty());
    }

    #[test]
    fn a_place_that_holds_no_note_is_as_if_it_were_not_there() {
        let ask = Ask {
            prompt: "which port does the kettle use at night?",
            here: &[1],
            now: NOW,
            ..Default::default()
        };
        let bits = |v: Vec<(u32, f32)>| -> Vec<(u32, u32)> {
            v.into_iter().map(|(n, s)| (n, s.to_bits())).collect()
        };
        let mut left = notes();
        left.remove(2);
        let want = bits(ask_of(&left, 0, 0, &ask));
        // The third note's facts are blank; its words are still in the lists.
        let mut p = part(&notes());
        p.facts[2 * lists::FACTS..3 * lists::FACTS].fill(0);
        let index = Index {
            parts: &[&p.facts],
            new: &[],
        };
        let got = rank(&ask, &index, |_, term, read| {
            if let Ok(at) = p.lists.binary_search_by_key(&term, |l| l.0) {
                read(&p.lists[at].1);
            }
            Ok::<_, Infallible>(())
        });
        assert_eq!(bits(got.unwrap().collect()), want);
    }

    #[test]
    fn the_same_bits_however_the_notes_are_kept() {
        let ask = Ask {
            prompt: "when do we release the kettle?",
            with_reply: Some("when do we release the kettle?\nThe teapot went out on Tuesday."),
            record: Some("src kettle port"),
            here: &[1],
            nowhere: &[],
            now: NOW,
            during: &[(NOW - 7 * DAY, NOW - 6 * DAY)],
        };
        let bits = |v: Vec<(u32, f32)>| -> Vec<(u32, u32)> {
            v.into_iter().map(|(n, s)| (n, s.to_bits())).collect()
        };
        let want = bits(ask_of(&notes(), 0, 0, &ask));
        for (folded, size) in [(5, 5), (5, 2), (3, 3), (4, 1)] {
            assert_eq!(
                bits(ask_of(&notes(), folded, size, &ask)),
                want,
                "{folded} by {size}"
            );
        }
    }

    #[test]
    fn the_reply_and_the_record_say_what_a_short_prompt_is_about() {
        let mut ask = Ask {
            prompt: "yes, do that",
            here: &[1],
            now: NOW,
            ..Default::default()
        };
        ask.with_reply = Some("yes, do that\nShall I paint the teapot?");
        assert_eq!(ask_of(&notes(), 2, 2, &ask)[0].0, 2);
        (ask.with_reply, ask.record) = (None, Some("nightly backups copy"));
        assert_eq!(ask_of(&notes(), 2, 2, &ask)[0].0, 5);
    }

    #[test]
    fn a_project_nobody_has_a_folder_for_is_no_project_unless_it_is_asked_from() {
        let score = |here: &[u16], nowhere: &[u16], number: u32| {
            let ask = Ask {
                prompt: "kettle",
                here,
                nowhere,
                now: NOW,
                ..Default::default()
            };
            let found = ask_of(&notes(), 3, 2, &ask);
            found.into_iter().find(|n| n.0 == number).unwrap().1
        };
        let more = score(&[1], &[2], 3) - score(&[1], &[], 3);
        assert!((more - WEIGHTS[NOWHERE]).abs() < 1e-4, "{more}");
        assert_eq!(score(&[1], &[1, 2], 1), score(&[1], &[], 1));
    }

    #[test]
    fn nothing_asked_nothing_kept_and_a_wrong_clock_are_no_trouble() {
        assert_eq!(ask_of(&[], 0, 0, &Ask::default()), []);
        let early = Ask {
            prompt: "the kettle",
            now: 5,
            ..Default::default()
        };
        let got = ask_of(&notes(), 5, 5, &early);
        assert!(got.len() >= 3);
        assert!(got.iter().all(|x| x.1.is_finite()));
    }

    #[test]
    fn what_is_of_the_day_asked_about_comes_first_and_nothing_is_left_out() {
        let at = |days: u32| NOW - days * DAY;
        let mut ask = Ask {
            prompt: "what did we agree about the kettle?",
            here: &[1],
            now: NOW,
            ..Default::default()
        };
        let before = ask_of(&notes(), 2, 2, &ask);
        assert_ne!(before[0].0, 4);
        let during = [(at(6), at(6))];
        ask.during = &during;
        let got = ask_of(&notes(), 2, 2, &ask);
        assert!(got.len() >= before.len() && got.iter().any(|n| n.0 == 4));
        let place = |of: &[(u32, f32)], n| of.iter().position(|x| x.0 == n).unwrap_or(9);
        assert!(place(&got, 4) < place(&before, 4), "{got:?} {before:?}");
        // A time that all of them are of says nothing.
        let all = [(0, NOW)];
        ask.during = &all;
        let got = ask_of(&notes(), 2, 2, &ask);
        let order = |of: &[(u32, f32)]| of.iter().map(|n| n.0).collect::<Vec<_>>();
        assert_eq!(order(&got)[..before.len()], order(&before)[..]);
    }

    #[test]
    fn how_near_a_note_is_changes_the_order_and_never_what_is_found() {
        let p = part(&notes());
        let index = Index {
            parts: &[&p.facts],
            new: &[],
        };
        let ask = Ask {
            prompt: "which port does the kettle use?",
            here: &[1],
            now: NOW,
            ..Default::default()
        };
        let lists = |_: usize, term: u32, read: &mut dyn FnMut(&[u8])| {
            if let Ok(at) = p.lists.binary_search_by_key(&term, |l| l.0) {
                read(&p.lists[at].1);
            }
            Ok::<_, Infallible>(())
        };
        let of = |near: &dyn Fn(u32) -> Option<Near>, w: &Weights| -> Vec<(u32, f32)> {
            rank_near(&ask, &index, lists, near, w).unwrap().collect()
        };
        let plain: Vec<(u32, f32)> = rank(&ask, &index, lists).unwrap().collect();
        let sorted = |mut v: Vec<(u32, f32)>| {
            v.sort_unstable_by_key(|n| n.0);
            v.into_iter().map(|n| n.0).collect::<Vec<_>>()
        };
        assert_eq!(plain[0].0, 1);
        for w in [&TOGETHER, &AHEAD] {
            assert_eq!(of(&|_| None, w), plain, "nothing known, nothing changed");
            let backups = |n: u32| Some(if n == 5 { [0.9; 2] } else { [0.1; 2] });
            let got = of(&backups, w);
            assert_eq!(got[0].0, 5);
            assert_eq!(sorted(got), sorted(plain.clone()));
            // One that is not known is as near as the others are, neither first for
            // it nor last.
            let same = of(&|_| Some([0.5; 2]), w);
            assert_eq!(of(&|n| (n != 1).then_some([0.5; 2]), w), same);
        }
    }

    #[test]
    fn a_list_that_cannot_be_read_is_the_callers_error() {
        let p = part(&notes());
        let index = Index {
            parts: &[&p.facts],
            new: &[],
        };
        let ask = Ask {
            prompt: "kettle",
            ..Default::default()
        };
        let failed = rank(&ask, &index, |_, _, _| Err("disk"));
        assert_eq!(failed.err(), Some("disk"));
    }

    #[test]
    fn the_newest_is_shown_for_an_older_note_a_little_below_it() {
        // 1 and 2 are older than 3; 9 no longer stands.
        let current = |n: u32| -> Result<Option<u32>, Infallible> {
            Ok(match n {
                1 | 2 => Some(3),
                9 => None,
                n => Some(n),
            })
        };
        let of = |ranked: &[(u32, f32)], most| -> Vec<(u32, f32, Option<u32>)> {
            let got = best(ranked.to_vec(), most, current).unwrap();
            got.iter()
                .map(|s| (s.number, s.score, s.stands_for))
                .collect()
        };
        let ranked = [(1, 9.0), (4, 8.5), (9, 8.2), (5, 8.0), (2, 7.5), (3, 2.0)];
        assert_eq!(
            of(&ranked, 9),
            [(4, 8.5, None), (5, 8.0, None), (3, 8.0, Some(1))],
            "each once, and of two in one place the one found by its own words"
        );
        assert_eq!(of(&ranked, 2).len(), 2);
        assert_eq!(of(&ranked, 0), []);
        // Its own words put it higher.
        let ranked = [(1, 9.0), (3, 8.9), (4, 8.5)];
        assert_eq!(of(&ranked, 2), [(3, 8.9, Some(1)), (4, 8.5, None)]);
        assert_eq!(of(&ranked[1..], 1), [(3, 8.9, None)]);
        // It was not found itself, and nothing else was.
        assert_eq!(of(&[(2, 1.0)], 5), [(3, 0.0, Some(2))]);
        assert_eq!(of(&[], 5), []);
        assert_eq!(best([(1, 1.0)], 5, |_| Err("disk")), Err("disk"));
    }
}
