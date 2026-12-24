//! Which notes are worth saying when nobody asked for any.
//!
//! Whoever searches is given the best there is, however little that is
//! ([`rank`](crate::rank)). A prompt asks for no note: with it comes one only where it
//! is likely enough to help, and most prompts of a day want none. So here a note is
//! weighed anew: by the same signs, each worth something else, by its place on its
//! subject, and by how near it is in what it means to the prompt and to the reply
//! before it. What that adds up to is held against a floor.
//!
//! The weights and the floor were learned from 295 real prompts of one ledger, for
//! which readers had said of every note that could be shown whether it would have
//! helped (`docs/design/footprint.md`, "Silence when no note fits").

use crate::maths::ln_1p;
use crate::rank::{best_less, ranked, signs, Ask, Index, Near, Ranked, Shown, Weights, AGE, WORDS};

/// What the signs of a note and its likenesses are worth.
const WORTH: Weights = Weights {
    signs: [
        0.3359,  // the share of the prompt's words that are in the note's label
        0.2302,  // the prompt's words, rare ones for more, and how often they are there
        7.0429,  // both again of the prompt with the reply
        0.0843,  //
        2.4448,  // the share of the words of the session's record
        -0.4363, // age
        1.0917,  // of a project asked from
        0.0,     // of no project
        0.975,   // the share of the prompt's word pieces
        2.8697,  // of those of the prompt with the reply
        0.0,     // of those of the record
    ],
    near: [11.9251, 2.5524],
};

/// What a note has to make up for with all of that: most are of no use.
const AGAINST: f32 = -14.2967;

/// What it has to come to. The floor and [`AGAINST`] are logarithms of odds: at the
/// floor three or four notes in a hundred help.
const FLOOR: f32 = -3.3168;

/// In a ledger with fewer notes than this the floor lies lower, by [`FALLS`] for each
/// time that there are fewer by the factor e: of twenty notes each is likelier to be
/// about what is being done than of five thousand, and there are no more than twenty
/// lines to be said for nothing.
const MANY: f32 = 3_000.0;
const FALLS: f32 = 0.4;

/// In a ledger whose first note is younger than this, in days, the floor lies higher, by
/// what a note has lost in worth once it is that old. Age tells the notes of a week from
/// those of last year; where all of them are of this week it takes nothing off any, and
/// they came over the floor for that alone.
const GROWN: f32 = 100.0;

/// What a word weighs that one note of five thousand has. In a smaller ledger every word
/// weighs less, and in a larger one more, so the two signs that add words up are brought
/// to this.
const RAREST: f32 = 8.1119;

/// What the place of an older note is worth less to the newest on its subject, as
/// [`FOLLOWED`](crate::FOLLOWED) is where somebody asks.
const FOLLOWED: f32 = 0.4138;

/// Where a note is taken to stand among the others, from the farthest to the nearest,
/// as long as nobody has read what it means. As near as they are on average would lose
/// it: half of the fresh notes that belong over the floor stayed under it then. This way it is one
/// in ten, and for every two that belong there one comes over it that does not.
const UNREAD: (usize, usize) = (3, 4);

/// Every note found, with how far it is over the floor, best first. Below nought it is
/// not to be said. `near` says of a note, by its number, how near it is; `lists` is as in
/// [`signs`]. What is found is what [`rank`](crate::rank) finds: no note that shares no word and no
/// piece with what is asked ever came over the floor.
pub fn likely<E>(
    ask: &Ask,
    index: &Index,
    lists: impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
    near: impl Fn(u32) -> Option<Near>,
) -> Result<Ranked, E> {
    let mut found = signs(ask, index, lists)?;
    let notes = || found.numbers.iter().filter(|n| **n != 0);
    let many = notes().count().max(1) as f32;
    let near: Vec<Option<Near>> = found.numbers.iter().map(|n| near(*n)).collect();
    let is_unread = |(n, near): (&u32, &Option<Near>)| *n != 0 && near.is_none();
    let unread = match found.numbers.iter().zip(&near).any(is_unread) {
        true => [0, 1].map(|k| among(near.iter().flatten().map(|n| n[k]).collect())),
        false => [0.0; 2],
    };
    let scale = RAREST / ln_1p((many - 0.5) / 1.5);
    for sign in &mut found.signs {
        WORDS.iter().for_each(|k| sign[*k] *= scale);
    }
    let ages = found.numbers.iter().zip(&found.signs);
    let ages = ages.filter(|(n, _)| **n != 0).map(|(_, sign)| sign[AGE]);
    let over = AGAINST - floor(many, ages.fold(0.0, f32::max));
    let more = |i: usize| {
        let [prompt, before] = near[i].unwrap_or(unread);
        prompt * WORTH.near[0] + before * WORTH.near[1] + over
    };
    Ok(ranked(ask, index, &found, &WORTH.signs, more))
}

/// The floor in a ledger of so many notes, the first of them of that age, as its
/// sign has it.
fn floor(many: f32, first: f32) -> f32 {
    let few = FALLS * ln_1p((MANY / many - 1.0).max(0.0));
    let young = -WORTH.signs[AGE] * (ln_1p(GROWN) - first).max(0.0);
    FLOOR - few + young
}

/// The one of `all` that stands at [`UNREAD`].
fn among(mut all: Vec<f32>) -> f32 {
    let at = (all.len() * UNREAD.0 / UNREAD.1).min(all.len().saturating_sub(1));
    match all.is_empty() {
        true => 0.0,
        false => *all.select_nth_unstable_by(at, f32::total_cmp).1,
    }
}

/// [`best`](crate::best) of what [`likely`] found: the newest on a subject for an older note.
pub fn best<E>(
    likely: impl IntoIterator<Item = (u32, f32)>,
    most: usize,
    current: impl FnMut(u32) -> Result<Option<u32>, E>,
) -> Result<Vec<Shown>, E> {
    best_less(FOLLOWED, likely, most, current)
}

/// What is said of `found`, best first: at most `places` of them, and at most `away` that
/// are from elsewhere. `look` makes of a note what is said and whether it is from
/// elsewhere, or nothing where the session has it already or it does not stand. Its
/// place then goes to the next one.
pub fn choose<N, T, E>(
    found: impl IntoIterator<Item = N>,
    places: usize,
    away: usize,
    mut look: impl FnMut(N) -> Result<Option<(T, bool)>, E>,
) -> Result<Vec<T>, E> {
    let (mut said, mut far) = (Vec::new(), 0);
    for note in found {
        if said.len() == places {
            break;
        }
        let Some((it, is_far)) = look(note)? else {
            continue;
        };
        if is_far && far == away {
            continue;
        }
        far += usize::from(is_far);
        said.push(it);
    }
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lists::part;
    use crate::{Doc, Note};
    use std::convert::Infallible;

    const NOW: u32 = 1_790_000_000;

    /// How far over the floor each of some notes is, by its number: `near` says how near
    /// each is.
    fn over(asked: &str, many: u32, near: impl Fn(u32) -> Option<Near>) -> Vec<(u32, f32)> {
        over_after(1, asked, many, near)
    }

    /// The same, where the first note is `days` old and the others are of yesterday.
    fn over_after(
        days: u32,
        asked: &str,
        many: u32,
        near: impl Fn(u32) -> Option<Near>,
    ) -> Vec<(u32, f32)> {
        let docs: Vec<Doc> = (1..=many)
            .map(|number| {
                let headline = match number {
                    1 => "The kettle listens on port 5433".into(),
                    2 => "The teapot is green, as agreed".into(),
                    n => format!("Entry {n} of the kettle's log"),
                };
                let note = Note {
                    number,
                    saved_at: NOW - 86_400 * if number == many { days } else { 1 },
                    project: 1,
                    headline: &headline,
                    ..Default::default()
                };
                Doc::of(&note, None)
            })
            .collect();
        let p = part(&docs);
        let index = Index {
            parts: &[&p.facts],
            new: &[],
        };
        let ask = Ask {
            prompt: asked,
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
        likely(&ask, &index, lists, near).unwrap().collect()
    }

    const ASKED: &str = "on which port does the kettle listen?";

    fn of(found: &[(u32, f32)], number: u32) -> f32 {
        found.iter().find(|n| n.0 == number).expect("it is found").1
    }

    #[test]
    fn a_note_is_over_the_floor_by_its_words_or_by_what_it_means_and_most_are_under_it() {
        let near = |n: u32| Some(if n == 7 { [0.8; 2] } else { [0.5; 2] });
        let found = over(ASKED, 40, near);
        let said = found.iter().take_while(|n| n.1 >= 0.0);
        let mut said: Vec<u32> = said.map(|n| n.0).collect();
        said.sort_unstable();
        assert_eq!(said, [1, 7], "{found:?}");
        let off = "what do we tell the others about lunch today, and who writes it in the log?";
        let found = over(off, 40, |_| Some([0.5; 2]));
        assert!(
            !found.is_empty() && found.iter().all(|n| n.1 < 0.0),
            "{found:?}"
        );
    }

    #[test]
    fn the_floor_falls_with_few_notes_and_stays_from_many_on() {
        let grown = ln_1p(GROWN);
        assert_eq!(floor(MANY, grown), FLOOR);
        assert_eq!(floor(50_000.0, grown), FLOOR);
        let at = |many: f32| FLOOR - floor(many, grown);
        assert!((at(300.0) - 0.921_034).abs() < 1e-5);
        assert!((at(1.0) - 3.202_547).abs() < 1e-5);
        assert!(at(20.0) > at(200.0) && at(200.0) > at(2_999.0));
    }

    #[test]
    fn the_floor_is_higher_in_a_young_ledger_and_no_note_comes_over_it_by_growing_old() {
        let at = |days: f32| floor(MANY, ln_1p(days)) - FLOOR;
        assert_eq!((at(GROWN), at(3_000.0)), (0.0, 0.0));
        // 0.4363 * ln(101 / (1 + days))
        assert!((at(0.0) - 2.013_577).abs() < 1e-5);
        assert!((at(1.0) - 1.711_157).abs() < 1e-5);
        assert!((at(45.0) - 0.343_141).abs() < 1e-5);
        // The first note tells the age, and every other one is held against that.
        let near = |_: u32| Some([0.6; 2]);
        let (young, old) = (over(ASKED, 40, near), over_after(400, ASKED, 40, near));
        for number in 1..40 {
            let more = of(&old, number) - of(&young, number);
            assert!((more - at(1.0)).abs() < 1e-3, "{number}: {more}");
        }
        assert!(of(&old, 40) < of(&young, 40) + at(1.0));
    }

    #[test]
    fn a_note_nobody_has_read_is_as_near_as_the_nearest_quarter_begins() {
        assert_eq!(among(vec![]), 0.0);
        assert_eq!(among(vec![0.4]), 0.4);
        assert_eq!(among(vec![0.9, 0.1, 0.3, 0.7]), 0.9);
        assert_eq!(among((0..100).rev().map(|n| n as f32).collect()), 75.0);
        let near = |n: u32| 0.4 + n as f32 / 100.0;
        let known = over(ASKED, 41, |n| Some([near(n); 2]));
        let unread = over(ASKED, 41, |n| (n != 1).then_some([near(n); 2]));
        // Of 2 to 41 it is the 31st.
        let more = (near(32) - near(1)) * (WORTH.near[0] + WORTH.near[1]);
        assert!((of(&unread, 1) - of(&known, 1) - more).abs() < 1e-3);
        for n in 3..=41 {
            assert_eq!(of(&unread, n), of(&known, n));
        }
    }

    #[test]
    fn five_are_said_three_of_them_from_elsewhere_and_what_is_passed_over_takes_no_place() {
        let said = |found: &[(u32, bool)], had: &[u32]| -> Vec<u32> {
            let look = |(n, far): (u32, bool)| {
                Ok::<_, Infallible>((!had.contains(&n)).then_some((n, far)))
            };
            choose(found.iter().copied(), 5, 3, look).unwrap()
        };
        let far: Vec<(u32, bool)> = (1..=9).map(|n| (n, n < 7)).collect();
        assert_eq!(said(&far, &[]), [1, 2, 3, 7, 8]);
        assert_eq!(said(&far, &[2, 7]), [1, 3, 4, 8, 9]);
        assert_eq!(said(&far[..2], &[1]), [2]);
        assert_eq!(said(&[], &[]), [] as [u32; 0]);
        let failed = choose([1], 5, 3, |_| Err::<Option<((), bool)>, _>("disk"));
        assert_eq!(failed, Err("disk"));
    }
}
