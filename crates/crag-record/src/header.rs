//! The header: what an entry's id is a hash of.
//!
//! It has a fixed layout with integers in big-endian, so every header has one
//! spelling and a reader takes any field by its offset:
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 1 | format, always 2 |
//! | 1 | 1 | kind |
//! | 2 | 32 | core id |
//! | 34 | 32 | writer: its Ed25519 public key |
//! | 66 | 4 | seq |
//! | 70 | 4 | height |
//! | 74 | 8 | created_at |
//! | 82 | 32 | prev |
//! | 114 | 32 | commitment |
//! | 146 | 1 | number of parents |
//! | 147 | 1 | behind |
//! | 148 | 32 each | parents |

use crate::{Error, Id, ENTRY, FORMAT, TIME_MAX};

/// The size of a header without parents.
const FIXED: usize = 148;

/// What an entry is. The numbers are the format's.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Makes a core.
    Genesis,
    /// Lets a key in.
    Writer,
    /// Ends a seat.
    WriterRemoved,
    Note,
    /// Says how one note relates to another.
    Relation,
    /// Erases the words of a note or an identity.
    Deletion,
    /// Says who the key that signs it is.
    Identity,
    /// Says that its writer wants to be asked before something is changed about a
    /// note, or no longer does.
    Ask,
}

impl Kind {
    fn of(byte: u8) -> Option<Kind> {
        use Kind::*;
        [
            Genesis,
            Writer,
            WriterRemoved,
            Note,
            Relation,
            Deletion,
            Identity,
            Ask,
        ]
        .get(usize::from(byte))
        .copied()
    }

    /// Whether a payload of this kind can be erased: a note's, an identity's,
    /// and that of any kind this version does not know. The others say who may
    /// write and what notes say about each other, and every copy needs them.
    ///
    /// An ask's can as well. Versions from before it treat it as a kind they do not
    /// know, and could not open an entry that was laid out otherwise.
    pub fn may_lose_words(kind: u8) -> bool {
        matches!(
            Kind::of(kind),
            None | Some(Kind::Note | Kind::Identity | Kind::Ask)
        )
    }
}

/// The signed part of an entry. It holds nothing that says what the words are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// A number and not a [`Kind`], so that an entry of a later version is
    /// kept and passed on.
    pub kind: u8,
    /// The id of the genesis entry; [`Id::NONE`] in that entry itself.
    pub core: Id,
    pub writer: [u8; 32],
    /// 0 for the writer's first entry in this core, then 1 more each time.
    pub seq: u32,
    /// 1 more than the highest height among the entries it links to.
    pub height: u32,
    /// Microseconds since the Unix epoch by the writer's clock. It is the
    /// writer's own claim, and nothing is decided by it.
    pub created_at: u64,
    /// The writer's previous entry in this core. In its first entry, the
    /// `Writer` entry that let the key in.
    pub prev: Id,
    /// The hash of the blinder and the payload.
    pub commitment: [u8; 32],
    /// 0, or which parent, counted from 1, this note is behind.
    pub behind: u8,
    pub parents: Vec<Id>,
}

impl Header {
    /// The most bytes in a header: one with 255 parents.
    pub(crate) const MAX: usize = FIXED + 32 * u8::MAX as usize;

    /// The bytes that are hashed. Panics with more than 255 parents, which
    /// [`sign`](crate::sign) refuses and [`Header::from_bytes`] never gives.
    pub fn to_bytes(&self) -> Vec<u8> {
        let parents = u8::try_from(self.parents.len()).expect("a header has at most 255 parents");
        let mut out = Vec::with_capacity(FIXED + 32 * self.parents.len());
        out.extend([FORMAT, self.kind]);
        out.extend(self.core.0);
        out.extend(self.writer);
        out.extend(self.seq.to_be_bytes());
        out.extend(self.height.to_be_bytes());
        out.extend(self.created_at.to_be_bytes());
        out.extend(self.prev.0);
        out.extend(self.commitment);
        out.extend([parents, self.behind]);
        for parent in &self.parents {
            out.extend(parent.0);
        }
        out
    }

    /// Reads a header of any kind. Whether its links make sense is not asked
    /// here.
    pub fn from_bytes(bytes: &[u8]) -> Result<Header, Error> {
        let (fixed, parents) = bytes.split_first_chunk::<FIXED>().ok_or(MALFORMED)?;
        let (parents, rest) = parents.as_chunks::<32>();
        if fixed[0] != FORMAT || !rest.is_empty() || parents.len() != usize::from(fixed[146]) {
            return Err(MALFORMED);
        }
        let header = Header {
            kind: fixed[1],
            core: Id(field(fixed, 2)),
            writer: field(fixed, 34),
            seq: u32::from_be_bytes(field(fixed, 66)),
            height: u32::from_be_bytes(field(fixed, 70)),
            created_at: u64::from_be_bytes(field(fixed, 74)),
            prev: Id(field(fixed, 82)),
            commitment: field(fixed, 114),
            behind: fixed[147],
            parents: parents.iter().copied().map(Id).collect(),
        };
        header.time_in_range()?;
        Ok(header)
    }

    /// The header `bytes` start with, and what follows it: a header says how
    /// long it is.
    pub(crate) fn split_from(bytes: &[u8]) -> Result<(&[u8], &[u8]), Error> {
        let parents = bytes.get(146).ok_or(MALFORMED)?;
        let len = FIXED + 32 * usize::from(*parents);
        bytes.split_at_checked(len).ok_or(MALFORMED)
    }

    /// Refuses an entry of another core. A core is named by its genesis entry,
    /// which cannot hold its own id.
    pub(crate) fn is_of(&self, id: &Id, core: &Id) -> Result<(), Error> {
        let of_this_core = match self.known() {
            Some(Kind::Genesis) => self.core == Id::NONE && id == core,
            _ => self.core == *core,
        };
        if !of_this_core {
            return Err(Error::Core);
        }
        Ok(())
    }

    /// Refuses a first entry that does not stand at height 0, and any other
    /// that does. Whether a height above 0 is right depends on the links.
    pub(crate) fn height_in_form(&self) -> Result<(), Error> {
        if (self.known() == Some(Kind::Genesis)) != (self.height == 0) {
            return Err(Error::Form("its height is not one its kind has"));
        }
        Ok(())
    }

    pub(crate) fn time_in_range(&self) -> Result<(), Error> {
        if self.created_at > TIME_MAX {
            return Err(Error::Form("its time is out of range"));
        }
        Ok(())
    }

    /// `None` for a kind of a later version.
    pub fn known(&self) -> Option<Kind> {
        Kind::of(self.kind)
    }

    /// The parents it was written over, and the one it is behind.
    pub fn split(&self) -> (Vec<Id>, Option<Id>) {
        let mut over = self.parents.clone();
        let behind = match usize::from(self.behind).checked_sub(1) {
            Some(at) if self.known() == Some(Kind::Note) && at < over.len() => {
                Some(over.remove(at))
            }
            _ => None,
        };
        (over, behind)
    }

    /// Whether the links are those the kind has, as far as this header alone
    /// can say: how many, in what order, and `behind` in a note only. What
    /// kinds of entry they lead to is not asked. False for an unknown kind.
    pub(crate) fn links_in_form(&self) -> bool {
        let parents = self.parents.as_slice();
        let ascending = parents.is_sorted_by(|a, b| a < b);
        let of_its_kind = match self.known() {
            None => false,
            Some(Kind::Genesis) => {
                parents.is_empty()
                    && (self.seq, self.height) == (0, 0)
                    && (self.core, self.prev) == (Id::NONE, Id::NONE)
            }
            Some(Kind::Writer | Kind::Identity) => parents.is_empty(),
            Some(Kind::WriterRemoved) => !parents.is_empty() && ascending,
            // A note behind another has at most one more parent.
            Some(Kind::Note) if self.behind > 0 => {
                ascending && parents.len() <= 2 && usize::from(self.behind) <= parents.len()
            }
            Some(Kind::Note) => ascending,
            // The third is the relation this one corrects.
            Some(Kind::Relation) => {
                matches!(parents, [note, to] | [note, to, _] if note != to)
            }
            Some(Kind::Deletion) => parents.len() == 1,
            // The second is the ask this one corrects.
            Some(Kind::Ask) => matches!(parents, [_] | [_, _]),
        };
        of_its_kind
            && parents.len() <= usize::from(u8::MAX)
            && (self.behind == 0 || self.known() == Some(Kind::Note))
    }
}

const MALFORMED: Error = Error::Form("its header is malformed");

/// `N` bytes of the fixed part from `at`.
fn field<const N: usize>(fixed: &[u8; FIXED], at: usize) -> [u8; N] {
    std::array::from_fn(|i| fixed[at + i])
}

/// The id of the entry with this header.
pub fn id_of(header: &[u8]) -> Id {
    Id(crag_crypto::sha256(ENTRY.over(&[header])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header with a different value in every byte that can have one.
    fn header(kind: u8, behind: u8, parents: &[u8]) -> Header {
        Header {
            kind,
            core: Id([1; 32]),
            writer: [2; 32],
            seq: 0x03040506,
            height: 0x0708090a,
            created_at: 0x0010_1112_1314_1516,
            prev: Id([0x17; 32]),
            commitment: [0x18; 32],
            behind,
            parents: parents.iter().map(|b| Id([*b; 32])).collect(),
        }
    }

    #[test]
    fn every_field_is_where_the_layout_says() {
        let bytes = header(3, 2, &[0x20, 0x21]).to_bytes();
        let expected = [
            vec![2, 3],
            vec![1; 32],
            vec![2; 32],
            vec![3, 4, 5, 6],
            vec![7, 8, 9, 10],
            vec![0, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16],
            vec![0x17; 32],
            vec![0x18; 32],
            vec![2, 2],
            vec![0x20; 32],
            vec![0x21; 32],
        ];
        assert_eq!(bytes, expected.concat());
        assert_eq!(bytes.len(), 148 + 2 * 32);
    }

    #[test]
    fn a_header_survives_the_round_trip() {
        let all: Vec<u8> = (0..255).collect();
        for parents in [&all[..0], &all[..1], &all[..]] {
            // A kind no version has yet is kept as it is.
            for kind in [0, 3, 7, 8, 255] {
                let header = header(kind, 9, parents);
                assert_eq!(Header::from_bytes(&header.to_bytes()), Ok(header));
            }
        }
    }

    #[test]
    fn a_header_of_another_form_is_refused() {
        let good = header(3, 0, &[1]).to_bytes();
        let mut other_format = good.clone();
        other_format[0] = 3;
        let mut fewer_parents = good.clone();
        fewer_parents[146] = 0;
        for bad in [
            &[][..],
            &good[..147],
            &good[..148],
            &good[..good.len() - 1],
            &[good.as_slice(), &[0]].concat(),
            &other_format,
            &fewer_parents,
        ] {
            assert_eq!(Header::from_bytes(bad), Err(MALFORMED));
        }
    }

    #[test]
    fn a_time_past_the_largest_number_is_refused() {
        let mut last = header(3, 0, &[]);
        last.created_at = TIME_MAX;
        assert_eq!(Header::from_bytes(&last.to_bytes()), Ok(last.clone()));
        last.created_at += 1;
        let err = Header::from_bytes(&last.to_bytes()).unwrap_err();
        assert_eq!(err, Error::Form("its time is out of range"));
    }

    #[test]
    #[should_panic(expected = "at most 255 parents")]
    fn a_header_never_miscounts_its_parents() {
        let mut header = header(3, 0, &[]);
        header.parents = vec![Id::NONE; 256];
        header.to_bytes();
    }

    #[test]
    fn a_note_behind_another_was_not_written_over_it() {
        let [a, b] = [Id([1; 32]), Id([2; 32])];
        let split = |kind, behind| header(kind, behind, &[1, 2]).split();
        assert_eq!(split(3, 0), (vec![a, b], None));
        assert_eq!(split(3, 1), (vec![b], Some(a)));
        assert_eq!(split(3, 2), (vec![a], Some(b)));
        // A place it does not have, or a kind that is behind nothing.
        assert_eq!(split(3, 3), (vec![a, b], None));
        assert_eq!(split(4, 1), (vec![a, b], None));
        assert_eq!(split(200, 1), (vec![a, b], None));
    }

    #[test]
    fn only_what_no_rule_needs_may_lose_its_words() {
        let may: Vec<u8> = (0..=255).filter(|k| Kind::may_lose_words(*k)).collect();
        assert_eq!(may, [vec![3], (6..=255).collect()].concat());
        for (byte, kind) in (0..=255).filter_map(|b| Some((b, Kind::of(b)?))) {
            assert_eq!(kind as u8, byte);
        }
    }

    #[test]
    fn each_kind_has_its_own_links() {
        let fits = |kind, behind, parents: &[u8]| header(kind, behind, parents).links_in_form();
        for kind in [1, 6] {
            assert!(fits(kind, 0, &[]));
            assert!(!fits(kind, 0, &[1]));
        }
        assert!(fits(2, 0, &[1]) && fits(2, 0, &[1, 2, 3]));
        assert!(!fits(2, 0, &[]) && !fits(2, 0, &[2, 1]) && !fits(2, 0, &[1, 1]));
        assert!(fits(3, 0, &[]) && fits(3, 0, &[1, 2, 3]));
        assert!(!fits(3, 0, &[2, 1]) && !fits(3, 0, &[1, 1]));
        assert!(fits(3, 1, &[1]) && fits(3, 1, &[1, 2]) && fits(3, 2, &[1, 2]));
        assert!(!fits(3, 1, &[]) && !fits(3, 2, &[1]) && !fits(3, 1, &[1, 2, 3]));
        // The first of a relation's parents is the note that relates.
        assert!(fits(4, 0, &[1, 2]) && fits(4, 0, &[2, 1]) && fits(4, 0, &[2, 1, 3]));
        assert!(!fits(4, 0, &[1]) && !fits(4, 0, &[1, 1]) && !fits(4, 0, &[1, 1, 3]));
        assert!(!fits(4, 0, &[1, 2, 3, 4]));
        assert!(fits(5, 0, &[1]));
        assert!(!fits(5, 0, &[]) && !fits(5, 0, &[1, 2]));
        // Only a note is behind another.
        assert!(!fits(4, 1, &[1, 2]) && !fits(5, 1, &[1]) && !fits(2, 1, &[1]));
        // The note comes first, whichever id is the smaller.
        assert!(fits(7, 0, &[1]) && fits(7, 0, &[1, 2]) && fits(7, 0, &[2, 1]));
        assert!(!fits(7, 0, &[]) && !fits(7, 0, &[1, 2, 3]) && !fits(7, 1, &[1]));
        assert!(!fits(8, 0, &[]));
    }

    #[test]
    fn a_genesis_entry_starts_from_nothing() {
        let genesis = Header {
            core: Id::NONE,
            seq: 0,
            height: 0,
            prev: Id::NONE,
            ..header(0, 0, &[])
        };
        assert!(genesis.links_in_form());
        let one = Id([1; 32]);
        for other in [
            Header {
                core: one,
                ..genesis.clone()
            },
            Header {
                seq: 1,
                ..genesis.clone()
            },
            Header {
                height: 1,
                ..genesis.clone()
            },
            Header {
                prev: one,
                ..genesis.clone()
            },
            Header {
                behind: 1,
                ..genesis.clone()
            },
            Header {
                parents: vec![one],
                ..genesis.clone()
            },
        ] {
            assert!(!other.links_in_form(), "{other:?}");
        }
    }
}
