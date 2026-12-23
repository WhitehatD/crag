//! The bytes notes are kept in.
//!
//! A note alone is its facts, 14 bytes (number, time saved, project, words in
//! the body, words in the label), and then its terms, 5 bytes each: the number
//! of a word ([`words::WORD`](crate::words::WORD) set) or the id of a word
//! piece, and what it weighs.
//!
//! A part is many notes together: the facts of all of them in one block, and
//! for each term a list of the notes it is in. A list holds, for each note,
//! how many places it stands after the one before, seven bits a byte with the
//! low ones first, and the weight. All numbers are little-endian.
//!
//! Bytes that were cut short or damaged give fewer notes, never a panic.

/// The most notes of one part.
pub const MOST: usize = 8192;

/// The length of a note's facts.
pub const FACTS: usize = 14;

const TERM: usize = 5;

/// A note as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Doc {
    pub number: u32,
    pub saved_at: u32,
    pub project: u16,
    /// Words in the body, and in what labels it.
    pub body: u16,
    pub label: u16,
    /// Each term with what it weighs, in order. For a word that is how often
    /// it is in the body (the high half) and in the label.
    pub terms: Vec<(u32, u8)>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Doc {
    fn put_facts(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.number.to_le_bytes());
        out.extend_from_slice(&self.saved_at.to_le_bytes());
        for x in [self.project, self.body, self.label] {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }

    /// A note with no terms, from [`FACTS`] bytes.
    pub(crate) fn of_facts(b: &[u8; FACTS]) -> Doc {
        Doc {
            number: u32_at(b, 0),
            saved_at: u32_at(b, 4),
            project: u16_at(b, 8),
            body: u16_at(b, 10),
            label: u16_at(b, 12),
            terms: Vec::new(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FACTS + self.terms.len() * TERM);
        self.put_facts(&mut out);
        for (term, weight) in &self.terms {
            out.extend_from_slice(&term.to_le_bytes());
            out.push(*weight);
        }
        out
    }

    /// The note `bytes` hold, or none when they are too few for one.
    pub fn from_bytes(bytes: &[u8]) -> Option<Doc> {
        let (facts, terms) = bytes.split_first_chunk()?;
        let (terms, _) = terms.as_chunks::<TERM>();
        Some(Doc {
            terms: terms.iter().map(|t| (u32_at(t, 0), t[4])).collect(),
            ..Doc::of_facts(facts)
        })
    }
}

/// Each term of the note `bytes` hold with what it weighs, in order.
pub fn terms(bytes: &[u8]) -> impl Iterator<Item = (u32, u8)> + '_ {
    let terms = bytes.get(FACTS..).unwrap_or_default();
    let (terms, _) = terms.as_chunks::<TERM>();
    terms.iter().map(|t| (u32_at(t, 0), t[4]))
}

/// What `term` weighs in the note `bytes` hold.
pub fn weight_in(bytes: &[u8], term: u32) -> Option<u8> {
    let (terms, _) = bytes.get(FACTS..)?.as_chunks::<TERM>();
    let i = terms.binary_search_by_key(&term, |t| u32_at(t, 0)).ok()?;
    Some(terms[i][4])
}

/// Many notes together.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Part {
    pub facts: Vec<u8>,
    /// Each term with its list, in order.
    pub lists: Vec<(u32, Vec<u8>)>,
}

/// `docs`, at most [`MOST`] of them, as a part. They keep their order.
pub fn part(docs: &[Doc]) -> Part {
    let mut out = Part::default();
    let mut all: Vec<(u32, u32, u8)> = Vec::new();
    for (place, d) in docs.iter().enumerate() {
        d.put_facts(&mut out.facts);
        all.extend(d.terms.iter().map(|(t, w)| (*t, place as u32, *w)));
    }
    all.sort_unstable();
    for same in all.chunk_by(|a, b| a.0 == b.0) {
        let notes = same.iter().map(|(_, place, weight)| (*place, *weight));
        out.lists.push((same[0].0, list(notes)));
    }
    out
}

/// `parts` and the notes `new` as one part of at most [`MOST`] notes, in order
/// of number and without the places that hold none: what [`part`] makes of all
/// of them, byte for byte, with never more than one list taken apart.
pub fn join(parts: &[Part], new: &[Doc]) -> Part {
    let new = part(new);
    let all: Vec<&Part> = parts.iter().chain([&new]).collect();
    // Where each note goes: the order of all of them by number.
    let mut order: Vec<(u32, usize, usize)> = Vec::new();
    for (from, p) in all.iter().enumerate() {
        let notes = numbers(&p.facts).enumerate().filter(|(_, n)| *n != 0);
        order.extend(notes.map(|(place, n)| (n, from, place)));
    }
    order.sort_unstable();
    let mut out = Part::default();
    let mut goes: Vec<Vec<Option<u32>>> = all
        .iter()
        .map(|p| vec![None; p.facts.len() / FACTS])
        .collect();
    for (to, (_, from, place)) in order.iter().enumerate() {
        goes[*from][*place] = Some(to as u32);
        let facts = &all[*from].facts[place * FACTS..(place + 1) * FACTS];
        out.facts.extend_from_slice(facts);
    }
    let mut at = vec![0; all.len()];
    let head = |at: &[usize], from: usize| all[from].lists.get(at[from]).map(|l| l.0);
    let mut notes: Vec<(u32, u8)> = Vec::new();
    while let Some(term) = (0..all.len()).filter_map(|from| head(&at, from)).min() {
        notes.clear();
        for from in 0..all.len() {
            if head(&at, from) == Some(term) {
                each(&all[from].lists[at[from]].1, |place, weight| {
                    if let Some(Some(to)) = goes[from].get(place) {
                        notes.push((*to, weight));
                    }
                });
                at[from] += 1;
            }
        }
        if !notes.is_empty() {
            notes.sort_unstable();
            out.lists.push((term, list(notes.iter().copied())));
        }
    }
    out
}

/// The list of notes at these places, in order, each with a weight.
fn list(notes: impl ExactSizeIterator<Item = (u32, u8)>) -> Vec<u8> {
    let (mut out, mut last) = (Vec::with_capacity(notes.len() * 2), 0);
    for (place, weight) in notes {
        put(&mut out, place - last);
        out.push(weight);
        last = place;
    }
    out.shrink_to_fit();
    out
}

/// The notes of a part, from its facts and its lists, given in order of term.
pub fn docs<'a>(facts: &[u8], lists: impl IntoIterator<Item = (u32, &'a [u8])>) -> Vec<Doc> {
    let mut out: Vec<Doc> = facts.as_chunks().0.iter().map(Doc::of_facts).collect();
    for (term, list) in lists {
        each(list, |place, weight| {
            if let Some(d) = out.get_mut(place) {
                d.terms.push((term, weight));
            }
        });
    }
    out
}

/// The number of each note of a part, from its facts; 0 at a place that holds
/// none.
pub fn numbers(facts: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let notes = facts.as_chunks::<FACTS>().0;
    notes.iter().map(|f| u32_at(f, 0))
}

/// Empty a place of a part: of the note that was there nothing is left in
/// `facts`, and the others stay where they are.
pub fn clear(facts: &mut [u8], place: usize) {
    if let Some(f) = facts.as_chunks_mut::<FACTS>().0.get_mut(place) {
        f.fill(0);
    }
}

/// `list` without the notes at the places for which `gone` is true, or none
/// when it holds none of them.
pub fn without(list: &[u8], gone: impl Fn(usize) -> bool) -> Option<Vec<u8>> {
    let (mut out, mut last, mut any) = (Vec::with_capacity(list.len()), 0, false);
    each(list, |place, weight| {
        if gone(place) {
            any = true;
        } else {
            put(&mut out, (place - last) as u32);
            out.push(weight);
            last = place;
        }
    });
    any.then_some(out)
}

/// Call `f` with the place in its part of each note of `list`, and with what
/// the term weighs there.
#[inline]
pub fn each(list: &[u8], mut f: impl FnMut(usize, u8)) {
    let (mut at, mut place) = (0, 0usize);
    loop {
        // Nearly every step is one byte, and the weight is the next.
        while let Some(&[step @ 0..0x80, weight]) = list.get(at..).and_then(|l| l.first_chunk()) {
            at += 2;
            place = place.saturating_add(usize::from(step));
            f(place, weight);
        }
        let Some(step) = get(list, &mut at) else {
            return;
        };
        let Some(weight) = list.get(at) else { return };
        at += 1;
        place = place.saturating_add(step as usize);
        f(place, *weight);
    }
}

fn put(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get(b: &[u8], at: &mut usize) -> Option<u32> {
    let mut v = 0;
    for shift in (0..32).step_by(7) {
        let c = *b.get(*at)?;
        *at += 1;
        v |= u32::from(c & 0x7f) << shift;
        if c < 0x80 {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_docs(n: u32) -> Vec<Doc> {
        (0..n)
            .map(|i| Doc {
                number: i * 3 + 1,
                saved_at: 1_790_000_000 + i,
                project: (i % 5) as u16,
                body: (i * 7 % 900) as u16,
                label: (i % 12) as u16,
                terms: (0..40)
                    .filter(|t| (i * 31 + t * 17) % 7 < 3 || i == 300)
                    .map(|t| (t * 0x0600_0001, (i + t) as u8))
                    .collect(),
            })
            .collect()
    }

    #[test]
    fn notes_come_back_as_they_went_in() {
        let docs_in = some_docs(700);
        for d in &docs_in {
            assert_eq!(Doc::from_bytes(&d.to_bytes()).as_ref(), Some(d));
            assert_eq!(weight_in(&d.to_bytes(), 7), None);
            for (t, w) in &d.terms {
                assert_eq!(weight_in(&d.to_bytes(), *t), Some(*w));
            }
        }
        let p = part(&docs_in);
        assert_eq!(p.facts.len(), 700 * FACTS);
        let lists = p.lists.iter().map(|(t, l)| (*t, l.as_slice()));
        assert_eq!(docs(&p.facts, lists), docs_in);
        assert_eq!(part(&[]), Part::default());
    }

    #[test]
    fn a_note_taken_out_of_the_lists_leaves_the_others_where_they_were() {
        let all = some_docs(400);
        let p = part(&all);
        let gone = |place: usize| place == 0 || place == 300;
        let left: Vec<_> = p
            .lists
            .iter()
            .map(|(t, l)| (*t, without(l, gone).unwrap_or(l.clone())))
            .collect();
        let got = docs(&p.facts, left.iter().map(|(t, l)| (*t, l.as_slice())));
        for (i, (a, b)) in all.iter().zip(&got).enumerate() {
            let want = if gone(i) { &[][..] } else { &a.terms };
            assert_eq!(b.terms, want, "{i}");
        }
        assert_eq!(without(&p.lists[0].1, |place| place > 400), None);
        let mut facts = p.facts.clone();
        clear(&mut facts, 300);
        clear(&mut facts, 9999);
        for (i, (a, n)) in all.iter().zip(numbers(&facts)).enumerate() {
            assert_eq!(n, if i == 300 { 0 } else { a.number });
        }
        assert_eq!(without(&[], |_| true), None);
    }

    #[test]
    fn parts_joined_are_what_all_their_notes_would_have_been_made_into() {
        let all = some_docs(700);
        let of = |keep: fn(usize) -> bool| -> Vec<Doc> {
            let kept = all.iter().enumerate().filter(|(i, _)| keep(*i));
            kept.map(|x| x.1.clone()).collect()
        };
        // Notes that fall between those of the others, and a note gone from one part.
        let mut a = part(&of(|i| i % 3 == 0));
        let (b, new) = (part(&of(|i| i % 3 == 1 && i > 200)), of(|i| i % 3 == 2));
        let gone = |place: usize| place == 7;
        clear(&mut a.facts, 7);
        for (_, l) in &mut a.lists {
            *l = without(l, gone).unwrap_or(std::mem::take(l));
        }
        a.lists.retain(|l| !l.1.is_empty());
        let left = of(|i| i != 21 && (i % 3 != 1 || i > 200));
        assert_eq!(join(&[a.clone(), b.clone()], &new), part(&left));
        assert_eq!(join(&[b, a], &new), part(&left), "in whatever order");
        assert_eq!(join(&[], &all), part(&all));
        assert_eq!(join(&[part(&all)], &[]), part(&all));
        assert_eq!(join(&[], &[]), Part::default());
        // A list that still names the place of a note that is gone.
        let mut p = part(&all[..2]);
        clear(&mut p.facts, 0);
        assert_eq!(join(&[p], &[]), part(&all[1..2]));
    }

    #[test]
    fn a_far_place_takes_more_bytes_and_comes_back() {
        let mut list = Vec::new();
        for step in [0, 127, 128, 8000, u32::MAX] {
            put(&mut list, step);
            list.push(9);
        }
        assert_eq!(list.len(), 1 + 1 + 2 + 2 + 5 + 5);
        let mut got = Vec::new();
        each(&list[..11], |place, w| got.push((place, w)));
        assert_eq!(got, [(0, 9), (127, 9), (255, 9), (8255, 9)]);
    }

    #[test]
    fn damaged_bytes_give_fewer_notes_and_no_panic() {
        let p = part(&some_docs(400));
        let whole = p.lists[3].1.clone();
        let count = |l: &[u8]| {
            let mut n = 0;
            each(l, |_, _| n += 1);
            n
        };
        for cut in 0..whole.len() {
            assert!(count(&whole[..cut]) <= count(&whole));
        }
        assert_eq!(count(&[0xff; 64]), 0);
        // A list that points past the end of its part.
        let list = [(7u32, &[0x80, 0x7f, 1][..])];
        assert_eq!(docs(&p.facts[..FACTS * 2 + 3], list).len(), 2);
        assert_eq!(Doc::from_bytes(&[1; FACTS - 1]), None);
        assert_eq!(Doc::from_bytes(&[1; FACTS + 4]).unwrap().terms, []);
        assert_eq!(weight_in(&[1; 3], 7), None);
    }
}
