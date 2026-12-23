//! Whether an entry counts.
//!
//! [`Entry::check`](crate::Entry::check) says that an entry is what its writer
//! signed. Whether that writer was let in, may write this, and was not removed
//! before it depends on other entries. [`judge`] answers for one entry from
//! those it links to, by these rules in this order:
//!
//! 1. A genesis entry starts from nothing. Its writer gets the first seat.
//! 2. An entry waits while one it links to is missing or waits itself, and
//!    falls with one whose key was never let in. An entry of another core is
//!    missing here.
//! 3. Its height is one more than the highest it links to. A note is put behind
//!    another only where that one already stands over what this one does.
//! 4. A writer's first entry follows the one that let its key in.
//! 5. Any other follows the writer's previous entry, unless that one handed the
//!    seat to another key.
//! 6. Its kind, its links and its words are in a form this version knows.
//! 7. An owner lets keys in, and removes writers and the owners after it.
//!
//! [`cuts`] is the eighth rule: the removals, and what an owner says of a computer that
//! made the core and is lost. It needs all of them at once.
//!
//! The answer depends on which entries a copy holds and never on the order they
//! came in.

use crate::{json, Header, Id, Kind, LetIn, Payload, Place, Role};
use crag_crypto::encoding::{hex, unhex};
use std::collections::{BTreeMap, BTreeSet};

/// What an entry is worth. The numbers are the format's.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Counts,
    /// An entry it links to is missing, or waits itself.
    Waits,
    /// Its key was never let in, its place is wrong, or it links to an entry in
    /// this state.
    Unadmitted,
    /// Its seat was removed, and the removal did not name it or anything after
    /// it.
    AfterRemoval,
    /// Its writer may not do this.
    NotPermitted,
    /// It is not in a form this version knows.
    NotUnderstood,
}

/// The place an owner gave someone in a core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seat {
    pub role: Role,
    /// The place of the entry that made the seat. Its id names the seat, and
    /// owners rank in the order of these places.
    pub rank: Place,
}

/// An entry another one links to, as far as judging needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub id: Id,
    pub header: Header,
    pub state: State,
    /// The seat it was written from.
    pub seat: Option<Seat>,
    /// What the words of a `writer` entry say. `None` for any other kind, and
    /// for words that are not understood.
    pub let_in: Option<LetIn>,
    /// Whether it is an identity that says which computers are one person's, or that one
    /// is out ([`Out`]). Nobody erases that: the computer would be back.
    pub stays: bool,
}

/// What [`judge`] finds. An entry that waits or is unadmitted has no seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judged {
    pub state: State,
    pub seat: Option<Seat>,
}

impl Linked {
    /// The seat of the key this entry lets in, where it lets one in.
    fn gives(&self) -> Option<Seat> {
        if !matches!(self.state, State::Counts | State::AfterRemoval) {
            return None;
        }
        match self.let_in.as_ref()? {
            LetIn::Added { role, .. } => Some(Seat {
                role: *role,
                rank: Place {
                    height: self.header.height,
                    id: self.id,
                },
            }),
            LetIn::Continues { .. } => self.seat,
        }
    }

    /// The seat with this name, if this entry was written from it or made it.
    fn shows(&self, seat: &Id) -> Option<Seat> {
        let both = [self.seat, self.gives()];
        both.into_iter().flatten().find(|s| s.rank.id == *seat)
    }
}

/// Rules 1 to 7 for an entry that passed [`Entry::check`](crate::Entry::check):
/// its id, its header and, while it has them, its words. `Counts` means that
/// these let it through; the caller then asks [`Cuts::keeps`].
///
/// `prev` and `parents` are what the header names, in its order, and `None` for
/// each that is not here. `stands` is asked only for a note that is behind
/// another and has a second parent: whether the first of the two stands over
/// the second ([`stands_over`](crate::stands_over)).
pub fn judge<E>(
    id: &Id,
    h: &Header,
    payload: Option<&[u8]>,
    prev: Option<&Linked>,
    parents: &[Option<Linked>],
    stands: impl FnOnce(&Id, &Id) -> Result<bool, E>,
) -> Result<Judged, E> {
    let stop = |state| Ok(Judged { state, seat: None });
    // Whoever holds several cores can find the entry of another one by its id.
    // What that says of a key or a note says nothing in this core.
    let is_here = |link: &&Linked| link.header.is_of(&link.id, &h.core).is_ok();
    let here: Vec<&Linked> = parents.iter().flatten().filter(is_here).collect();
    let seat = if h.known() == Some(Kind::Genesis) {
        let rank = Place { height: 0, id: *id };
        let role = Role::Owner;
        h.links_in_form().then_some(Seat { role, rank })
    } else {
        let missing = here.len() < h.parents.len();
        let Some(prev) = prev.filter(is_here).filter(|_| !missing) else {
            return stop(State::Waits);
        };
        let any = |state| prev.state == state || here.iter().any(|p| p.state == state);
        if any(State::Waits) {
            return stop(State::Waits);
        }
        if any(State::Unadmitted) || !in_place(h, prev, &here, stands)? {
            return stop(State::Unadmitted);
        }
        seat_after(h, prev)
    };
    let Some(seat) = seat else {
        return stop(State::Unadmitted);
    };
    Ok(Judged {
        state: allowed(h, payload, &here, &seat),
        seat: Some(seat),
    })
}

/// Rule 3.
fn in_place<E>(
    h: &Header,
    prev: &Linked,
    parents: &[&Linked],
    stands: impl FnOnce(&Id, &Id) -> Result<bool, E>,
) -> Result<bool, E> {
    let heights = parents.iter().map(|p| p.header.height);
    let highest = heights.fold(prev.header.height, u32::max);
    if highest.checked_add(1) != Some(h.height) {
        return Ok(false);
    }
    if h.known() != Some(Kind::Note) || h.behind == 0 {
        return Ok(true);
    }
    match h.split() {
        (over, Some(above)) if over.len() < 2 && all_are(parents, &[Kind::Note]) => {
            over.first().map_or(Ok(true), |lower| stands(&above, lower))
        }
        _ => Ok(false),
    }
}

/// Rules 4 and 5: the seat of an entry whose writer's previous one is `prev`.
fn seat_after(h: &Header, prev: &Linked) -> Option<Seat> {
    if h.seq == 0 {
        let (LetIn::Added { key, .. } | LetIn::Continues { key }) = prev.let_in.as_ref()?;
        return prev.gives().filter(|_| *key == h.writer);
    }
    let handed_over =
        matches!(prev.let_in, Some(LetIn::Continues { .. })) && prev.state != State::NotUnderstood;
    let next = prev.header.writer == h.writer && prev.header.seq == h.seq - 1;
    prev.seat.filter(|_| next && !handed_over)
}

/// Rules 6 and 7, for an entry written from `seat`.
fn allowed(h: &Header, payload: Option<&[u8]>, parents: &[&Linked], seat: &Seat) -> State {
    let Some(kind) = h.known().filter(|_| h.links_in_form()) else {
        return State::NotUnderstood;
    };
    let linked = match kind {
        Kind::Note => all_are(parents, &[Kind::Note]),
        Kind::Relation => {
            let (notes, corrects) = parents.split_at(2);
            all_are(notes, &[Kind::Note])
                && all_are(corrects, &[Kind::Relation])
                && corrects
                    .iter()
                    .all(|r| r.header.parents.starts_with(&h.parents[..2]))
        }
        Kind::Deletion => all_are(parents, &[Kind::Note, Kind::Identity]),
        Kind::Ask => {
            let (note, corrects) = parents.split_at(1);
            all_are(note, &[Kind::Note])
                && all_are(corrects, &[Kind::Ask])
                && corrects
                    .iter()
                    .all(|ask| ask.header.parents.first() == h.parents.first())
        }
        // Rule 7 looks at what a removal names. The others link to nothing.
        _ => true,
    };
    if !linked {
        return State::NotUnderstood;
    }
    let words = match payload {
        Some(bytes) => json::decode(bytes).and_then(|o| Payload::read(kind, &o, parents.len())),
        // Erased words cannot be asked, and any writer may write a note or an ask.
        None if Kind::may_lose_words(h.kind) => return State::Counts,
        None => return State::NotUnderstood,
    };
    match words {
        Err(_) => State::NotUnderstood,
        Ok(Payload::Writer(LetIn::Added { .. })) if seat.role != Role::Owner => State::NotPermitted,
        Ok(Payload::Deletion) if parents.iter().any(|p| p.stays) => State::NotPermitted,
        Ok(Payload::WriterRemoved(removed)) => {
            let shown = parents.iter().map(|p| p.shows(&removed.seat));
            match shown.collect::<Option<Vec<Seat>>>() {
                None => State::NotUnderstood,
                Some(shown) if shown.iter().all(|s| may_remove(seat, s)) => State::Counts,
                Some(_) => State::NotPermitted,
            }
        }
        Ok(_) => State::Counts,
    }
}

/// An owner may remove any writer, and any owner that came after it.
fn may_remove(signer: &Seat, removed: &Seat) -> bool {
    signer.role == Role::Owner && (removed.role == Role::Writer || signer.rank < removed.rank)
}

fn all_are(parents: &[&Linked], kinds: &[Kind]) -> bool {
    let is = |p: &&Linked| p.header.known().is_some_and(|k| kinds.contains(&k));
    parents.iter().all(is)
}

/// A `writer_removed` entry that rules 1 to 7 let through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// Its own place.
    pub place: Place,
    /// The rank of the seat it was written from.
    pub rank: Place,
    /// The seat it removes.
    pub seat: Id,
}

/// What an owner says, in a link `out` of its identity, of the computer that made the core
/// when that one is theirs too and is lost or sold (section 2.4 of the format).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Out {
    /// The key that made the core.
    pub key: [u8; 32],
    /// The number of the first core key it does not get.
    pub until: u32,
    /// The last entry of its seat that the owner had.
    pub last: Id,
}

impl Out {
    /// The name of the link.
    pub fn text(&self) -> String {
        format!("ed25519:{} {} {}", hex(&self.key), self.until, self.last)
    }

    /// `None` for anything but what [`Out::text`] gives.
    pub fn read(text: &str) -> Option<Out> {
        let mut parts = text.strip_prefix("ed25519:")?.split(' ');
        let out = Out {
            key: unhex(parts.next()?).ok()?.try_into().ok()?,
            until: parts.next()?.parse().ok()?,
            last: parts.next()?.parse().ok()?,
        };
        (out.text() == text).then_some(out)
    }
}

/// An [`Out`] that has effect when it is kept: section 3.3 of the format says what makes it
/// one. Of each seat it is the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaving {
    /// The place of the identity it is in.
    pub place: Place,
    /// The rank of the seat that signed it.
    pub rank: Place,
    /// The last entry the creator's seat keeps.
    pub last: Id,
}

/// What the eighth rule asks of the entries a copy holds.
pub trait Chains {
    type Error;

    /// The seat an entry was written from.
    fn seat(&mut self, id: &Id) -> Result<Id, Self::Error>;

    /// The parents of a removal: the last entries its seat keeps. A core can
    /// hold many removals, and each can name 255.
    fn last(&mut self, removal: &Id) -> Result<Vec<Id>, Self::Error>;

    /// Whether `id` is `last`, or is reached from it by following `prev`
    /// through entries of one seat.
    fn leads(&mut self, last: &Id, id: &Id) -> Result<bool, Self::Error>;
}

/// The removals that apply: the seats they end, and what each of those keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cuts {
    core: Id,
    last: BTreeMap<Id, BTreeSet<Id>>,
    outs: BTreeSet<Id>,
}

/// Applies the removals of a core, those of the first owner first. One applies
/// only if those before it leave it standing, so of two owners who remove each
/// other the same one goes on every copy.
///
/// No removal can name the creator's seat. What ends that is an owner who is the same
/// person and says that the computer is out, and it comes before every removal: whoever has
/// that computer now could otherwise remove the owner first. When the creator's seat
/// removed that owner as well, and neither knew of the other, nothing here shows which of
/// the two computers was lost. Then neither goes on.
pub fn cuts<C: Chains>(
    core: &Id,
    mut outs: Vec<Leaving>,
    mut removals: Vec<Removal>,
    chains: &mut C,
) -> Result<Cuts, C::Error> {
    removals.sort_by_key(|r| (r.rank, r.place));
    outs.sort_by_key(|o| (o.rank, o.place));
    let mut taken: Vec<Leaving> = Vec::new();
    let mut with_taken: Option<Cuts> = None;
    for out in outs {
        // The first is asked about in the core as it is with it. A later one is not: what
        // the lost computer let in could otherwise say how long that one counts.
        let keeps = match &with_taken {
            Some(cuts) => cuts.keeps(&out.place.id, chains)?,
            None => {
                let alone = std::slice::from_ref(&out);
                applied(core, alone, &[], &removals, chains)?.keeps(&out.place.id, chains)?
            }
        };
        if keeps {
            taken.push(out);
            with_taken = Some(applied(core, &taken, &[], &removals, chains)?);
        }
    }
    let by: Vec<Id> = taken.iter().map(|out| out.rank.id).collect();
    applied(core, &taken, &by, &removals, chains)
}

/// The core with these computers of its creator's out, and every removal that is kept then.
/// One by the creator of a seat in `either` applies all the same.
fn applied<C: Chains>(
    core: &Id,
    outs: &[Leaving],
    either: &[Id],
    removals: &[Removal],
    chains: &mut C,
) -> Result<Cuts, C::Error> {
    let mut cuts = Cuts {
        core: *core,
        last: BTreeMap::new(),
        outs: outs.iter().map(|out| out.place.id).collect(),
    };
    if !outs.is_empty() {
        let last = outs.iter().map(|out| out.last);
        cuts.last.insert(*core, last.collect());
    }
    for removal in removals {
        let is_mutual = removal.rank.id == *core && either.contains(&removal.seat);
        if is_mutual || cuts.keeps(&removal.place.id, chains)? {
            let last = chains.last(&removal.place.id)?;
            cuts.last.entry(removal.seat).or_default().extend(last);
        }
    }
    Ok(cuts)
}

impl Cuts {
    /// Whether no removal cuts this entry off. Either its seat has none, or one
    /// of the last entries that seat keeps leads to it. The same must hold for
    /// the entry that made the seat, and so on up to the creator's.
    ///
    /// An entry that is cut off may still be older than the removal. This says
    /// only that the owner who removed the seat did not hold it.
    pub fn keeps<C: Chains>(&self, id: &Id, chains: &mut C) -> Result<bool, C::Error> {
        let mut id = *id;
        loop {
            let seat = chains.seat(&id)?;
            if let Some(kept) = self.last.get(&seat) {
                let mut found = false;
                for last in kept {
                    found = found || chains.leads(last, &id)?;
                }
                if !found {
                    return Ok(false);
                }
            }
            if seat == self.core {
                return Ok(true);
            }
            // Only the first entry of a core makes the seat it was written
            // from, and this one is of another core.
            if seat == id {
                return Ok(false);
            }
            id = seat;
        }
    }

    /// Each seat that was removed, with the last entries it keeps.
    pub fn seats(&self) -> impl Iterator<Item = (&Id, &BTreeSet<Id>)> {
        self.last.iter()
    }

    /// Whether this identity takes the computer that made the core out.
    pub fn takes_out(&self, id: &Id) -> bool {
        self.outs.contains(id)
    }
}

/// The rules themselves are tested on whole cores in `tests/rules.rs`. Here is
/// what no core can hold.
#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: Kind, height: u32, behind: u8, parents: &[Id]) -> Header {
        Header {
            kind: kind as u8,
            core: Id([9; 32]),
            writer: [1; 32],
            seq: height,
            height,
            created_at: 0,
            prev: Id([8; 32]),
            commitment: [0; 32],
            behind,
            parents: parents.to_vec(),
        }
    }

    fn linked(id: Id, height: u32) -> Linked {
        let rank = Place { height: 0, id };
        let role = Role::Writer;
        Linked {
            id,
            header: header(Kind::Note, height, 0, &[]),
            state: State::Counts,
            seat: Some(Seat { role, rank }),
            let_in: None,
            stays: false,
        }
    }

    fn state(
        h: &Header,
        prev: &Linked,
        parents: &[Option<Linked>],
        stands: impl FnOnce(&Id, &Id) -> Result<bool, &'static str>,
    ) -> Result<State, &'static str> {
        judge(&Id([7; 32]), h, None, Some(prev), parents, stands).map(|judged| judged.state)
    }

    /// It would take four billion entries to get there honestly.
    #[test]
    fn a_height_does_not_wrap() {
        let never = |_: &Id, _: &Id| panic!("nothing is behind anything");
        let next = |height| {
            let mut h = header(Kind::Note, height, 0, &[]);
            h.seq = 1;
            h
        };
        let mut prev = linked(Id([8; 32]), u32::MAX - 1);
        prev.header.seq = 0;
        assert_eq!(state(&next(u32::MAX), &prev, &[], never), Ok(State::Counts));
        prev.header.height = u32::MAX;
        assert_eq!(state(&next(0), &prev, &[], never), Ok(State::Unadmitted));
    }

    /// Somebody who holds two cores looks a link up by its id alone. An entry
    /// that takes its seat from the other core has none here.
    #[test]
    fn a_link_into_another_core_is_missing() {
        let other = Id([5; 32]);
        let genesis = |id: Id| Linked {
            header: Header {
                core: Id::NONE,
                prev: Id::NONE,
                ..header(Kind::Genesis, 0, 0, &[])
            },
            ..linked(id, 0)
        };
        let never = |_: &Id, _: &Id| panic!("nothing is behind anything");
        let h = header(Kind::Note, 1, 0, &[]);
        assert_eq!(state(&h, &genesis(h.core), &[], never), Ok(State::Counts));
        assert_eq!(state(&h, &genesis(other), &[], never), Ok(State::Waits));

        let mut theirs = linked(Id([3; 32]), 0);
        let over = |note: &Linked| {
            let h = header(Kind::Note, 1, 0, &[note.id]);
            state(&h, &genesis(h.core), &[Some(note.clone())], never)
        };
        assert_eq!(over(&theirs), Ok(State::Counts));
        theirs.header.core = other;
        assert_eq!(over(&theirs), Ok(State::Waits));
    }

    /// A caller that let such an entry in all the same gets an answer.
    #[test]
    fn a_seat_of_another_core_is_never_kept() {
        struct Own;
        impl Chains for Own {
            type Error = std::convert::Infallible;
            fn seat(&mut self, id: &Id) -> Result<Id, Self::Error> {
                Ok(*id)
            }
            fn last(&mut self, _: &Id) -> Result<Vec<Id>, Self::Error> {
                panic!("nothing is removed")
            }
            fn leads(&mut self, _: &Id, _: &Id) -> Result<bool, Self::Error> {
                panic!("no seat has ended")
            }
        }
        let [core, other] = [Id([1; 32]), Id([2; 32])];
        let cuts = cuts(&core, vec![], vec![], &mut Own).unwrap();
        assert_eq!(cuts.keeps(&core, &mut Own), Ok(true));
        assert_eq!(cuts.keeps(&other, &mut Own), Ok(false));
    }

    /// `Entry::check` refuses such an entry before it gets here.
    #[test]
    fn only_a_note_or_an_identity_is_let_through_without_words() {
        let prev = linked(Id([8; 32]), 5);
        for (kind, expected) in [
            (Kind::Identity, State::Counts),
            (Kind::Writer, State::NotUnderstood),
        ] {
            let h = header(kind, 6, 0, &[]);
            let never = |_: &Id, _: &Id| panic!("nothing is behind anything");
            assert_eq!(state(&h, &prev, &[], never), Ok(expected));
        }
    }

    #[test]
    fn a_walk_that_fails_is_not_an_answer() {
        let [above, lower] = [Id([1; 32]), Id([2; 32])];
        let h = header(Kind::Note, 6, 1, &[above, lower]);
        let prev = linked(Id([8; 32]), 5);
        let parents = [linked(above, 4), linked(lower, 3)].map(Some);
        let asked = |answer: Result<bool, &'static str>| {
            let stands = |a: &Id, b: &Id| {
                assert_eq!((*a, *b), (above, lower));
                answer
            };
            state(&h, &prev, &parents, stands)
        };
        assert_eq!(asked(Ok(true)), Ok(State::Counts));
        assert_eq!(asked(Ok(false)), Ok(State::Unadmitted));
        assert_eq!(asked(Err("the disk is gone")), Err("the disk is gone"));
    }

    /// Others read it with a program of their own, so it has one form.
    #[test]
    fn an_out_is_written_in_one_way() {
        let out = Out {
            key: [0xab; 32],
            until: 4,
            last: Id([7; 32]),
        };
        let text = out.text();
        assert_eq!(
            text,
            format!("ed25519:{} 4 {}", "ab".repeat(32), "07".repeat(32))
        );
        assert_eq!(Out::read(&text), Some(out));
        for other in [
            text.replace(" 4 ", " +4 "),
            text.replace(" 4 ", " 04 "),
            text.replace(" 4 ", " 4294967296 "),
            text.replace("abab", "ABab"),
            format!("{text} "),
            text.replace("ed25519", "p256"),
            text[..text.len() - 2].to_string(),
        ] {
            assert_eq!(Out::read(&other), None, "{other}");
        }
    }

    #[test]
    fn a_removal_is_not_applied_on_a_guess() {
        struct Broken;
        impl Chains for Broken {
            type Error = &'static str;
            fn seat(&mut self, _: &Id) -> Result<Id, &'static str> {
                Err("the disk is gone")
            }
            fn last(&mut self, _: &Id) -> Result<Vec<Id>, &'static str> {
                Err("the disk is gone")
            }
            fn leads(&mut self, _: &Id, _: &Id) -> Result<bool, &'static str> {
                Err("the disk is gone")
            }
        }
        let [core, seat] = [Id([1; 32]), Id([2; 32])];
        let rank = Place {
            height: 0,
            id: core,
        };
        let place = Place {
            height: 5,
            id: seat,
        };
        let removal = Removal { place, rank, seat };
        let none = cuts(&core, vec![], vec![], &mut Broken).unwrap();
        assert_eq!(none.seats().count(), 0);
        let failed = cuts(&core, vec![], vec![removal], &mut Broken);
        assert_eq!(failed, Err("the disk is gone"));
    }
}
