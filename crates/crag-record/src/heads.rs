//! Which notes answer a subject, and which are replaced.
//!
//! A note stands over each note it was written over, and over whatever those
//! stand over. A note signed late is the exception: the note it is behind
//! stands over it, and it stands over its other parent. The heads of a subject
//! are the live notes no other live note stands over. Two or more mean that
//! nobody has settled it, and nothing here picks one.
//!
//! Everything here takes a function that reads one note, and reads as few as
//! the answer needs.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::Hash;

/// A note's place, as its header gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Links<N> {
    /// Higher than the height of every note in `over`, and of `behind`.
    pub height: u32,
    /// The notes it was written over.
    pub over: Vec<N>,
    /// The note it is behind, which stands over it.
    pub behind: Option<N>,
}

/// The notes of `live` no other note of it stands over, in the order of
/// `live`. Asks for no note twice, and for none when `live` has only one.
pub fn heads<N: Copy + Eq + Hash, E>(
    live: &[N],
    links: impl FnMut(N) -> Result<Links<N>, E>,
) -> Result<Vec<N>, E> {
    if live.len() < 2 {
        return Ok(live.to_vec());
    }
    // One note is always a head, so the walk is over once one is left.
    let left = walk(live, live, 1, links)?;
    Ok(live.iter().copied().filter(|n| left.contains(n)).collect())
}

/// The notes of `live` that `from` stands over, in the order of `live`.
pub fn under<N: Copy + Eq + Hash, E>(
    from: N,
    live: &[N],
    links: impl FnMut(N) -> Result<Links<N>, E>,
) -> Result<Vec<N>, E> {
    under_any(&[from], live, links)
}

/// The notes of `live` that any of `from` stands over, in the order of `live`, and
/// none of `from` itself. However many those are, it costs one walk.
pub fn under_any<N: Copy + Eq + Hash, E>(
    from: &[N],
    live: &[N],
    links: impl FnMut(N) -> Result<Links<N>, E>,
) -> Result<Vec<N>, E> {
    let upper: HashSet<N> = from.iter().copied().collect();
    let others = live.iter().copied().filter(|n| !upper.contains(n));
    let mut others: Vec<N> = others.collect();
    if !others.is_empty() {
        let left = walk(from, &others, 0, links)?;
        others.retain(|n| !left.contains(n));
    }
    Ok(others)
}

/// Whether `upper` stands over `lower`. A note does not stand over itself.
pub fn stands_over<N: Copy + Eq + Hash, E>(
    upper: N,
    lower: N,
    links: impl FnMut(N) -> Result<Links<N>, E>,
) -> Result<bool, E> {
    Ok(walk(&[upper], &[lower], 0, links)?.is_empty())
}

/// Those of `wanted` that no other note of `from` stands over. Stops once no
/// more than `spare` are left.
///
/// The walk goes down from `from` through `over` alone, highest first. That
/// reaches everything: a note is only ever put behind one that already stood
/// over what it is put over (rule 3 of `judge`), so a way that leads through it
/// can be replaced by the way that was there before. What is behind a note is
/// found with the note.
fn walk<N: Copy + Eq + Hash, E>(
    from: &[N],
    wanted: &[N],
    spare: usize,
    mut links: impl FnMut(N) -> Result<Links<N>, E>,
) -> Result<HashSet<N>, E> {
    let mut walk = Walk {
        left: wanted.iter().copied().collect(),
        behind: HashMap::new(),
        followed: from.iter().copied().collect(),
        met: Vec::new(),
        next: BinaryHeap::new(),
    };

    // The wanted notes, and up from each the one it is behind, and the one
    // that is behind. The last has the lowest place the wanted one is found at.
    let mut read: HashMap<N, Links<N>> = HashMap::new();
    let mut lowest: Vec<(u32, N)> = Vec::new();
    for &note in wanted {
        let mut at = Some(note);
        while let Some(note) = at.filter(|n| !read.contains_key(n)) {
            let found = links(note)?;
            match found.behind {
                Some(above) => walk.behind.entry(above).or_default().push(note),
                None => lowest.push((found.height, note)),
            }
            at = found.behind;
            read.insert(note, found);
        }
    }
    lowest.sort_unstable_by_key(|(height, _)| *height);
    let mut lowest = lowest.into_iter().peekable();
    // Each note is followed once, so what was read of it is not needed again.
    let mut links = |note: N| read.remove(&note).map_or_else(|| links(note), Ok);

    for &note in from {
        let behind = walk.behind.remove(&note).unwrap_or_default();
        walk.find(behind);
        walk.follow(links(note)?);
    }
    while let Some((highest, at)) = walk.next.pop() {
        while lowest.next_if(|(_, note)| !walk.wants(note)).is_some() {}
        let done = lowest.peek().is_none_or(|(height, _)| highest <= *height);
        if done || walk.left.len() <= spare {
            break;
        }
        walk.follow(links(walk.met[at])?);
    }
    Ok(walk.left)
}

struct Walk<N> {
    /// The wanted notes not found yet.
    left: HashSet<N>,
    /// The notes behind each note, until it is found.
    behind: HashMap<N, Vec<N>>,
    /// The notes whose links were followed, or are in `next`.
    followed: HashSet<N>,
    /// The notes come to, in that order.
    met: Vec<N>,
    /// Those still to be followed, by their number in `met`, each with the
    /// greatest height it can have. Its own is known once it is read.
    next: BinaryHeap<(u32, usize)>,
}

impl<N: Copy + Eq + Hash> Walk<N> {
    /// Whether coming to this note would find something.
    fn wants(&self, note: &N) -> bool {
        self.left.contains(note) || self.behind.contains_key(note)
    }

    /// Finds these notes and every note behind one of them.
    fn find(&mut self, mut notes: Vec<N>) {
        while let Some(note) = notes.pop() {
            self.left.remove(&note);
            notes.extend(self.behind.remove(&note).unwrap_or_default());
        }
    }

    /// Comes to each note this one was written over.
    fn follow(&mut self, from: Links<N>) {
        for &note in &from.over {
            if self.wants(&note) {
                self.find(vec![note]);
            }
            if self.followed.insert(note) {
                self.next
                    .push((from.height.saturating_sub(1), self.met.len()));
                self.met.push(note);
            }
        }
    }
}

/// Whether `note` is replaced. `by` gives the notes that replace one directly,
/// by statements that have effect.
///
/// A note is replaced when some note leads to it that it does not lead to in
/// turn. So two notes that replace each other both stay, and so does a longer
/// circle: neither statement is later than the other in a sense anyone could
/// stand behind. A note that replaces one of a circle from outside replaces all
/// of it.
pub fn replaced<N: Copy + Eq + Hash, E>(
    note: N,
    mut by: impl FnMut(N) -> Result<Vec<N>, E>,
) -> Result<bool, E> {
    // Up to every note that leads to this one. Of two notes in `replaces`, the
    // second replaces the first.
    let mut leading = HashSet::from([note]);
    let mut replaces: HashMap<N, Vec<N>> = HashMap::new();
    let mut next = vec![note];
    while let Some(lower) = next.pop() {
        let uppers = by(lower)?;
        // Nothing leads to a note at the top, this one included.
        if uppers.is_empty() {
            return Ok(lower != note);
        }
        for upper in uppers {
            replaces.entry(upper).or_default().push(lower);
            if leading.insert(upper) {
                next.push(upper);
            }
        }
    }
    // Each is replaced by another, so there is a circle. Down again from this
    // note, to those of them it leads to itself. That is all of them, this note
    // too, when it is in the circle and nothing outside replaces it.
    next.push(note);
    while let Some(upper) = next.pop() {
        for lower in replaces.remove(&upper).unwrap_or_default() {
            if leading.remove(&lower) {
                next.push(lower);
            }
        }
    }
    Ok(!leading.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    /// Notes by number, each linking to earlier ones.
    #[derive(Default)]
    struct Notes(Vec<Links<usize>>);

    impl Notes {
        fn add(&mut self, over: &[usize], behind: Option<usize>) -> usize {
            let below = over.iter().chain(&behind).map(|n| self.0[*n].height);
            self.0.push(Links {
                height: below.max().map_or(0, |h| h + 1),
                over: over.to_vec(),
                behind,
            });
            self.0.len() - 1
        }

        /// Gives a note's links, once.
        fn once(&self) -> impl FnMut(usize) -> Result<Links<usize>, Infallible> + '_ {
            let mut asked = HashSet::new();
            move |n| {
                assert!(asked.insert(n), "{n} is read twice");
                Ok(self.0[n].clone())
            }
        }

        fn heads(&self, live: &[usize]) -> Vec<usize> {
            heads(live, self.once()).unwrap()
        }

        /// What stands under each note, by the definition alone.
        fn by_definition(&self) -> Vec<HashSet<usize>> {
            let mut steps: Vec<Vec<usize>> = self.0.iter().map(|l| l.over.clone()).collect();
            for (n, links) in self.0.iter().enumerate() {
                if let Some(above) = links.behind {
                    steps[above].push(n);
                }
            }
            let reach = |from: usize| {
                let (mut found, mut next) = (HashSet::new(), steps[from].clone());
                while let Some(n) = next.pop() {
                    if found.insert(n) {
                        next.extend(&steps[n]);
                    }
                }
                found
            };
            (0..self.0.len()).map(reach).collect()
        }
    }

    #[test]
    fn the_heads_are_the_notes_nothing_stands_over() {
        let mut notes = Notes::default();
        let a = notes.add(&[], None);
        let b = notes.add(&[a], None);
        let c = notes.add(&[b], None);
        assert!(notes.heads(&[]).is_empty());
        assert_eq!(notes.heads(&[a]), [a]);
        assert_eq!(notes.heads(&[a, b, c]), [c]);
        // The way from one live note to another leads through one that is not.
        assert_eq!(notes.heads(&[c, a]), [c]);

        let other = notes.add(&[a], None);
        assert_eq!(notes.heads(&[other, a, b, c]), [other, c]);
        let merge = notes.add(&[c, other], None);
        assert_eq!(notes.heads(&[a, b, c, other, merge]), [merge]);
        // One of the two that were merged, and the merge gone.
        assert_eq!(notes.heads(&[a, c, other]), [c, other]);
        assert_eq!(notes.heads(&[a, other]), [other]);
    }

    #[test]
    fn a_subject_can_have_255_heads() {
        let mut notes = Notes::default();
        let first = notes.add(&[], None);
        let all: Vec<usize> = (0..255).map(|_| notes.add(&[first], None)).collect();
        let live = [&[first], all.as_slice()].concat();
        assert_eq!(notes.heads(&live), all);
        let merge = notes.add(&all, None);
        assert_eq!(notes.heads(&[live, vec![merge]].concat()), [merge]);
    }

    #[test]
    fn a_late_note_stands_between_the_two_it_was_put_between() {
        let mut notes = Notes::default();
        let old = notes.add(&[], None);
        let new = notes.add(&[old], None);
        let late = notes.add(&[old], Some(new));
        assert_eq!(notes.heads(&[old, new, late]), [new]);
        assert_eq!(
            under(new, &[old, new, late], notes.once()),
            Ok(vec![old, late])
        );
        assert_eq!(under(late, &[old, new, late], notes.once()), Ok(vec![old]));
        // Without the note above it, it is what the subject has.
        assert_eq!(notes.heads(&[old, late]), [late]);
    }

    #[test]
    fn two_late_notes_leave_one_head_when_the_note_above_goes() {
        let mut notes = Notes::default();
        let head = notes.add(&[], None);
        let one = notes.add(&[], Some(head));
        let two = notes.add(&[one], Some(head));
        assert_eq!(notes.heads(&[head, one, two]), [head]);
        assert_eq!(notes.heads(&[one, two]), [two]);
        // One behind another that is behind.
        let third = notes.add(&[], Some(two));
        assert_eq!(notes.heads(&[head, one, two, third]), [head]);
        assert_eq!(notes.heads(&[head, third]), [head]);
        // Nobody said which of these came first.
        assert_eq!(notes.heads(&[one, third]), [one, third]);
    }

    #[test]
    fn a_late_note_settles_nothing_between_two_heads() {
        let mut notes = Notes::default();
        let old = notes.add(&[], None);
        let [a, b] = [0, 1].map(|_| notes.add(&[old], None));
        let late = notes.add(&[old], Some(b));
        assert_eq!(notes.heads(&[old, a, b, late]), [a, b]);
    }

    #[test]
    fn a_note_does_not_stand_over_itself() {
        let mut notes = Notes::default();
        let a = notes.add(&[], None);
        let b = notes.add(&[a], None);
        assert_eq!(stands_over(b, a, notes.once()), Ok(true));
        assert_eq!(stands_over(a, b, notes.once()), Ok(false));
        for n in [a, b] {
            assert_eq!(stands_over(n, n, notes.once()), Ok(false));
            assert_eq!(under(n, &[n], notes.once()), Ok(vec![]));
        }
    }

    /// 5,000 notes on one subject, each saved over the one before and related
    /// to notes on another.
    #[test]
    fn a_long_chain_is_read_once_and_its_other_links_never() {
        let mut notes = Notes::default();
        let (mut live, mut others) = (Vec::new(), Vec::new());
        for i in 0..5000 {
            others.push(notes.add(
                &others.last().copied().into_iter().collect::<Vec<_>>(),
                None,
            ));
            let mut over = vec![others[i], others[i / 2]];
            over.dedup();
            over.extend(live.last());
            live.push(notes.add(&over, None));
        }
        let mut calls = 0;
        let mut once = notes.once();
        let found = heads(&live, |n| {
            calls += 1;
            assert!(live.binary_search(&n).is_ok(), "{n} is on another subject");
            once(n)
        });
        assert_eq!(found, Ok(vec![live[4999]]));
        assert!(calls <= live.len(), "{calls}");
    }

    /// The walk does not go below the lowest note it is still looking for.
    #[test]
    fn an_open_subject_is_read_down_to_its_lowest_head() {
        let mut notes = Notes::default();
        let first = notes.add(&[], None);
        let mut last = first;
        for _ in 0..1000 {
            last = notes.add(&[last], None);
        }
        // The first note is found at once, and the thousand between are not
        // read for the two that are open.
        let [a, b] = [0, 1].map(|_| notes.add(&[last, first], None));
        let mut calls = 0;
        let mut once = notes.once();
        let found = heads(&[first, a, b], |n| {
            calls += 1;
            once(n)
        });
        assert_eq!((found, calls), (Ok(vec![a, b]), 3));
    }

    /// A late note is high in its core and low on its subject. It does not send
    /// the walk on once the answer is known.
    #[test]
    fn a_high_late_note_is_not_followed_for_nothing() {
        let mut notes = Notes::default();
        let first = notes.add(&[], None);
        let old = notes.add(&[first], None);
        let deleted = notes.add(&[old], None);
        let low = notes.add(&[first], Some(old));
        notes.0[low].height = 100;
        let late = notes.add(&[old], Some(deleted));
        let mut read = Vec::new();
        let mut once = notes.once();
        let found = heads(&[low, old, late], |n| {
            read.push(n);
            once(n)
        });
        assert_eq!(found, Ok(vec![late]));
        assert_eq!(read, [low, old, late, deleted]);
    }

    #[test]
    fn an_error_from_the_reader_is_passed_on() {
        let links = |_| Err::<Links<usize>, _>("the disk is gone");
        assert_eq!(heads(&[1, 2], links), Err("the disk is gone"));
        assert_eq!(under(1, &[2], links), Err("the disk is gone"));
        assert_eq!(stands_over(1, 2, links), Err("the disk is gone"));
        let by = |_| Err::<Vec<usize>, _>("the disk is gone");
        assert_eq!(replaced(1, by), Err("the disk is gone"));
    }

    /// The numbers of a fixed sequence, each below `n`.
    fn dice(seed: u64) -> impl FnMut(usize) -> usize {
        let mut state = seed;
        move |n| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) % n as u64) as usize
        }
    }

    /// Against the definition, on graphs with late notes placed as rule 3
    /// allows.
    #[test]
    fn the_walk_finds_what_the_definition_says() {
        for seed in 0..400 {
            let mut roll = dice(seed);
            let mut notes = Notes::default();
            for n in 0..30 {
                let mut some = |most: usize| -> Vec<usize> {
                    let count = if n == 0 { 0 } else { roll(most + 1) };
                    let picked: HashSet<usize> = (0..count).map(|_| roll(n)).collect();
                    picked.into_iter().collect()
                };
                let (over, above) = (some(3), some(1));
                match above.first() {
                    Some(&above) => {
                        let under = &notes.by_definition()[above];
                        let lower = over.into_iter().find(|n| under.contains(n));
                        notes.add(&lower.into_iter().collect::<Vec<_>>(), Some(above));
                    }
                    None => {
                        notes.add(&over, None);
                    }
                }
            }
            let below = notes.by_definition();
            let live: Vec<usize> = (0..30).filter(|_| roll(3) > 0).collect();
            let covered = |n: &usize| live.iter().any(|from| below[*from].contains(n));
            let expected: Vec<usize> = live.iter().copied().filter(|n| !covered(n)).collect();
            assert_eq!(notes.heads(&live), expected, "seed {seed}");
            let several: Vec<usize> = (0..30).filter(|_| roll(8) == 0).collect();
            let found = under_any(&several, &live, notes.once()).unwrap();
            let is_under = |n: &usize| {
                !several.contains(n) && several.iter().any(|from| below[*from].contains(n))
            };
            let expected = live.iter().copied().filter(is_under);
            assert!(
                found.into_iter().eq(expected),
                "seed {seed}, under {several:?}"
            );
            for (from, below) in below.iter().enumerate() {
                assert!(!below.contains(&from), "seed {seed}");
                let found = under(from, &live, notes.once()).unwrap();
                let expected = live.iter().copied().filter(|n| below.contains(n));
                assert!(found.into_iter().eq(expected), "seed {seed}, under {from}");
                for lower in 0..30 {
                    let found = stands_over(from, lower, notes.once());
                    let expected = below.contains(&lower);
                    assert_eq!(found, Ok(expected), "seed {seed}, {from} over {lower}");
                }
            }
        }
    }

    /// Whether each of `notes` is replaced, given who replaces whom.
    fn replaced_of(notes: usize, pairs: &[(usize, usize)]) -> Vec<usize> {
        let by = |n| {
            let uppers = pairs.iter().filter(|(_, lower)| *lower == n);
            Ok::<_, Infallible>(uppers.map(|(upper, _)| *upper).collect())
        };
        (0..notes).filter(|n| replaced(*n, by).unwrap()).collect()
    }

    #[test]
    fn a_circle_stays_until_something_outside_replaces_it() {
        assert!(replaced_of(2, &[]).is_empty());
        assert_eq!(replaced_of(3, &[(2, 1), (1, 0)]), [0, 1]);
        // One of itself, two of each other, three around.
        assert!(replaced_of(1, &[(0, 0)]).is_empty());
        assert!(replaced_of(2, &[(0, 1), (1, 0)]).is_empty());
        let circle = [(0, 1), (1, 2), (2, 0)];
        assert!(replaced_of(3, &circle).is_empty());
        // What a circle replaces is replaced, though the circle is not.
        assert_eq!(replaced_of(4, &[&circle[..], &[(1, 3)]].concat()), [3]);
        let outside = [&circle[..], &[(3, 1)]].concat();
        assert_eq!(replaced_of(4, &outside), [0, 1, 2]);
        // Two circles, one replacing the other.
        let two = [&circle[..], &[(3, 4), (4, 3), (4, 0)]].concat();
        assert_eq!(replaced_of(5, &two), [0, 1, 2]);
    }

    #[test]
    fn replaced_agrees_with_its_definition() {
        for seed in 0..500 {
            let mut roll = dice(seed);
            let count = 2 + roll(7);
            let pairs: Vec<_> = (0..roll(12)).map(|_| (roll(count), roll(count))).collect();
            let leads = |from: usize| {
                let (mut found, mut next) = (HashSet::new(), vec![from]);
                while let Some(n) = next.pop() {
                    for (_, lower) in pairs.iter().filter(|(upper, _)| *upper == n) {
                        if found.insert(*lower) {
                            next.push(*lower);
                        }
                    }
                }
                found
            };
            let leads: Vec<HashSet<usize>> = (0..count).map(leads).collect();
            let expected: Vec<usize> = (0..count)
                .filter(|n| (0..count).any(|i| leads[i].contains(n) && !leads[*n].contains(&i)))
                .collect();
            assert_eq!(
                replaced_of(count, &pairs),
                expected,
                "seed {seed}: {pairs:?}"
            );
        }
    }
}
