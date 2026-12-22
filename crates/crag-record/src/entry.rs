//! One entry: making it, and checking it alone.

use crate::{id_of, json, Error, Header, Id, Kind, Payload};
use crate::{LEAF, PAYLOAD, PAYLOAD_MAX, SIGNATURE, SMALL_MAX};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::Message;

/// The words of an entry, and what hides them in its commitment. They are kept
/// and erased together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub blinder: [u8; 32],
    /// The bytes that were signed, never written again from what they say.
    pub payload: Vec<u8>,
}

impl Body {
    /// What the header of the entry these words belong to holds of them.
    pub fn commitment(&self) -> [u8; 32] {
        commitment(&self.blinder, &self.payload)
    }
}

/// An entry as it is kept and passed on. Nothing is known to be true of one
/// before [`Entry::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub header: Vec<u8>,
    pub signature: [u8; 64],
    /// `None` once the words were erased.
    pub body: Option<Body>,
}

/// What a writer decides about a new entry. The rest follows from its key, the
/// words and the blinder.
#[derive(Debug, Clone)]
pub struct Draft<'a> {
    /// `None` makes a genesis entry, and with it a core.
    pub core: Option<Id>,
    pub seq: u32,
    pub height: u32,
    /// Microseconds since the Unix epoch.
    pub created_at: u64,
    pub prev: Id,
    pub parents: Vec<Id>,
    /// The one of `parents` this note is behind.
    pub behind: Option<Id>,
    pub payload: &'a Payload,
}

const LINKS: Error = Error::Form("its links are not in the known form");

/// Makes an entry. The blinder is 32 random bytes, used for this entry alone.
///
/// Refuses a draft no reader would understand: a payload with something its
/// kind does not allow, words above the limit, or links that are not in the
/// number and order the kind has. Whether `seq`, `height` and the links are
/// right for the core is for the caller, who has the other entries.
pub fn sign(d: &Draft, key: &SigningKey, blinder: [u8; 32]) -> Result<(Id, Entry), Error> {
    let kind = d.payload.kind();
    let object = d.payload.to_object();
    Payload::read(kind, &object, d.parents.len())?;
    let payload = json::encode(&object)?;
    fits(kind as u8, &payload)?;

    let behind = match d.behind {
        None => 0,
        Some(id) => 1 + d.parents.iter().position(|p| *p == id).ok_or(LINKS)?,
    };
    let header = Header {
        kind: kind as u8,
        core: d.core.unwrap_or(Id::NONE),
        writer: *key.verifying_key().as_bytes(),
        seq: d.seq,
        height: d.height,
        created_at: d.created_at,
        prev: d.prev,
        commitment: commitment(&blinder, &payload),
        behind: u8::try_from(behind).map_err(|_| LINKS)?,
        parents: d.parents.clone(),
    };
    let genesis = kind == Kind::Genesis;
    if d.core.is_none() != genesis || !header.links_in_form() {
        return Err(LINKS);
    }
    header.time_in_range()?;
    Ok(sign_header(&header, Body { blinder, payload }, key))
}

/// Signs a header as it is, whatever it says.
fn sign_header(header: &Header, body: Body, key: &SigningKey) -> (Id, Entry) {
    let header = header.to_bytes();
    let id = id_of(&header);
    let entry = Entry {
        header,
        signature: key.sign(SIGNATURE.over(&[&id.0])),
        body: Some(body),
    };
    (id, entry)
}

fn commitment(blinder: &[u8; 32], payload: &[u8]) -> [u8; 32] {
    crag_crypto::sha256(PAYLOAD.over(&[blinder, payload]))
}

/// What a public log keeps of an entry. It says nothing about the words, not even
/// to somebody who guesses them, so it can stay there after they are erased.
///
/// The signature is in it, or somebody could have an entry in another's name
/// logged today, steal the key next month and sign it then. Whoever checks a leaf
/// makes it from an entry that verifies: one that does not proves nothing.
pub fn leaf(id: &Id, signature: &[u8; 64]) -> [u8; 32] {
    crag_crypto::sha256(LEAF.over(&[&id.0, signature]))
}

/// Whether `key` made this signature of the entry `id`. A server that holds the
/// entry sealed has both beside it, and finds out this way whose of the keys it
/// knows wrote it. That the entry is what `id` says is for whoever can open it.
pub fn signed_by(id: &Id, signature: &[u8; 64], key: &[u8; 32]) -> bool {
    verify(key, SIGNATURE.over(&[&id.0]), signature).is_ok()
}

/// Refuses a signature `key` did not make, and a key no honest signer has.
pub(crate) fn verify(key: &[u8; 32], message: Message, signature: &[u8]) -> Result<(), Error> {
    VerifyingKey::from_bytes(key)?
        .verify(message, signature)
        .map_err(|_| Error::Signature)
}

/// Refuses a payload above the limit of its kind.
fn fits(kind: u8, payload: &[u8]) -> Result<(), Error> {
    let most = if Kind::may_lose_words(kind) {
        PAYLOAD_MAX
    } else {
        SMALL_MAX
    };
    if payload.len() > most {
        return Err(Error::TooLong(payload.len(), most));
    }
    Ok(())
}

impl Entry {
    /// Everything that can be asked of an entry alone: that its header has the
    /// right form and a sound key, that the writer signed it, that it is of
    /// this core and stands above its first entry, and that its words are
    /// canonical, within their limit and the ones signed. Words may be missing
    /// only where they can be erased.
    ///
    /// An entry that fails is never kept: nobody can say who wrote it, or what
    /// it says. One that passes may still count for nothing, which only the
    /// entries it links to can tell.
    pub fn check(&self, core: &Id) -> Result<(Id, Header), Error> {
        let header = Header::from_bytes(&self.header)?;
        let id = id_of(&self.header);
        verify(&header.writer, SIGNATURE.over(&[&id.0]), &self.signature)?;
        header.is_of(&id, core)?;
        header.height_in_form()?;
        self.words_in_form(header.kind)?;
        if let Some(body) = &self.body {
            json::decode(&body.payload)?;
            if body.commitment() != header.commitment {
                return Err(Error::Words);
            }
        }
        Ok((id, header))
    }

    /// Whether an entry of this kind may have words of this length, or none.
    pub(crate) fn words_in_form(&self, kind: u8) -> Result<(), Error> {
        match &self.body {
            Some(body) => fits(kind, &body.payload),
            None if Kind::may_lose_words(kind) => Ok(()),
            None => Err(Error::Missing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Genesis, Late, LetIn, Note, Rel, Removed, Role, TIME_MAX};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(&[seed; 32]).unwrap()
    }

    fn genesis() -> Payload {
        Payload::Genesis(Genesis {
            name: "acme/backend".into(),
            label: "laptop".into(),
        })
    }

    fn note(story: &str) -> Payload {
        Payload::Note(Note {
            story: story.into(),
            note_type: "decision".into(),
            ..Note::default()
        })
    }

    /// The first entry of a core, or one right after it.
    fn draft(core: Option<Id>, payload: &Payload) -> Draft<'_> {
        let next = u32::from(core.is_some());
        Draft {
            core,
            seq: next,
            height: next,
            created_at: 1,
            prev: core.unwrap_or(Id::NONE),
            parents: vec![],
            behind: None,
            payload,
        }
    }

    fn core() -> Id {
        sign(&draft(None, &genesis()), &key(1), [0; 32]).unwrap().0
    }

    /// Signs what `sign` would refuse to: any kind, core and words.
    fn forced(kind: u8, core: Id, payload: &[u8]) -> (Id, Entry) {
        let body = Body {
            blinder: [5; 32],
            payload: payload.to_vec(),
        };
        let header = Header {
            kind,
            core,
            writer: *key(1).verifying_key().as_bytes(),
            seq: 0,
            height: u32::from(kind != 0),
            created_at: 0,
            prev: Id::NONE,
            commitment: commitment(&body.blinder, &body.payload),
            behind: 0,
            parents: vec![],
        };
        sign_header(&header, body, &key(1))
    }

    #[test]
    fn what_is_signed_says_what_the_draft_said() {
        let payload = note("one");
        let [a, b] = [Id([1; 32]), Id([2; 32])];
        let d = Draft {
            seq: 7,
            height: 9,
            parents: vec![a, b],
            behind: Some(b),
            ..draft(Some(core()), &payload)
        };
        let (id, entry) = sign(&d, &key(1), [3; 32]).unwrap();
        let (checked, header) = entry.check(&core()).unwrap();
        assert_eq!(checked, id);
        assert_eq!(header.known(), Some(Kind::Note));
        assert_eq!(header.writer, *key(1).verifying_key().as_bytes());
        assert_eq!((header.seq, header.height, header.created_at), (7, 9, 1));
        assert_eq!((header.core, header.prev), (core(), core()));
        assert_eq!(header.split(), (vec![a], Some(b)));
        let words = json::decode(&entry.body.unwrap().payload).unwrap();
        assert_eq!(Payload::read(Kind::Note, &words, 2), Ok(payload));
    }

    #[test]
    fn the_same_words_have_another_id_each_time() {
        let payload = note("the same words");
        let d = draft(Some(core()), &payload);
        let [(one, a), (two, b)] = [[1; 32], [2; 32]].map(|b| sign(&d, &key(1), b).unwrap());
        assert_ne!(one, two);
        assert_eq!(a.body.unwrap().payload, b.body.unwrap().payload);
    }

    #[test]
    fn an_entry_of_another_core_is_refused() {
        let (other, second) = sign(&draft(None, &genesis()), &key(2), [0; 32]).unwrap();
        assert!(second.check(&other).is_ok());
        assert_eq!(second.check(&core()), Err(Error::Core));
        let payload = note("n");
        let (_, entry) = sign(&draft(Some(other), &payload), &key(1), [0; 32]).unwrap();
        assert!(entry.check(&other).is_ok());
        assert_eq!(entry.check(&core()), Err(Error::Core));
    }

    #[test]
    fn a_genesis_entry_that_names_a_core_is_of_none() {
        let named = Id([7; 32]);
        let (id, entry) = forced(0, named, b"{}");
        assert_eq!(entry.check(&id), Err(Error::Core));
        assert_eq!(entry.check(&named), Err(Error::Core));
    }

    /// The first entry of a core is the first line of every file of it.
    #[test]
    fn only_a_genesis_entry_stands_at_height_0() {
        for kind in 0..=7 {
            let genesis = kind == 0;
            let (id, entry) = forced(kind, if genesis { Id::NONE } else { core() }, b"{}");
            let mut header = Header::from_bytes(&entry.header).unwrap();
            header.height = u32::from(genesis);
            let core = if genesis { None } else { Some(core()) };
            assert!(entry.check(&core.unwrap_or(id)).is_ok(), "{kind}");
            let (id, entry) = sign_header(&header, entry.body.unwrap(), &key(1));
            let err = Error::Form("its height is not one its kind has");
            assert_eq!(entry.check(&core.unwrap_or(id)), Err(err), "{kind}");
        }
    }

    #[test]
    fn a_kind_of_a_later_version_is_kept() {
        let (id, entry) = forced(9, core(), br#"{"new":1}"#);
        let (checked, header) = entry.check(&core()).unwrap();
        assert_eq!((checked, header.kind, header.known()), (id, 9, None));
    }

    #[test]
    fn only_words_that_can_be_erased_may_be_missing() {
        for kind in 0..=7 {
            let genesis = kind == 0;
            let (id, mut entry) = forced(kind, if genesis { Id::NONE } else { core() }, b"{}");
            let core = if genesis { id } else { core() };
            let whole = entry.check(&core);
            assert!(whole.is_ok(), "{kind}");
            entry.body = None;
            let without = match kind {
                3 | 6 | 7 => whole,
                _ => Err(Error::Missing),
            };
            assert_eq!(entry.check(&core), without, "{kind}");
        }
    }

    #[test]
    fn each_kind_has_its_limit() {
        // `{"a":"xx"}` with as many x as make `size` bytes.
        let words = |size: usize| format!(r#"{{"a":"{}"}}"#, "x".repeat(size - 8)).into_bytes();
        for (kind, most) in [
            (1, SMALL_MAX),
            (4, SMALL_MAX),
            (3, PAYLOAD_MAX),
            (6, PAYLOAD_MAX),
            (200, PAYLOAD_MAX),
        ] {
            let check = |size| forced(kind, core(), &words(size)).1.check(&core());
            assert!(check(most).is_ok(), "{kind}");
            assert_eq!(check(most + 1), Err(Error::TooLong(most + 1, most)));
        }
        let sign = |payload| sign(&draft(Some(core()), &payload), &key(1), [0; 32]);
        let err = sign(note(&"x".repeat(PAYLOAD_MAX))).unwrap_err();
        assert!(matches!(err, Error::TooLong(_, PAYLOAD_MAX)), "{err}");
        let writer = Payload::Writer(LetIn::Added {
            key: [1; 32],
            role: Role::Writer,
            label: "x".repeat(SMALL_MAX),
        });
        let err = sign(writer).unwrap_err();
        assert!(matches!(err, Error::TooLong(_, SMALL_MAX)), "{err}");
    }

    #[test]
    fn sign_refuses_links_its_kind_does_not_have() {
        let core = Some(core());
        let [a, b, c] = [1, 2, 3].map(|i| Id([i; 32]));
        let too_many: Vec<Id> = (0..=255).map(|i| Id([i; 32])).collect();
        let refused = |d: Draft| assert_eq!(sign(&d, &key(1), [0; 32]), Err(LINKS), "{d:?}");

        let plain = note("n");
        for (parents, behind) in [
            (vec![b, a], None),
            (vec![a, a], None),
            (vec![a], Some(b)),
            (vec![a, b, c], Some(a)),
            (too_many.clone(), None),
            (too_many, Some(Id([255; 32]))),
        ] {
            refused(Draft {
                parents,
                behind,
                ..draft(core, &plain)
            });
        }
        let removal = Payload::WriterRemoved(Removed { seat: a, epoch: 0 });
        for payload in [removal, Payload::Relation(Rel::See), Payload::Deletion] {
            refused(draft(core, &payload));
        }
        // A genesis entry in a core, any other in none, and one that is not
        // its writer's first.
        let genesis = genesis();
        refused(draft(core, &genesis));
        refused(draft(None, &plain));
        refused(Draft {
            seq: 1,
            ..draft(None, &genesis)
        });
    }

    #[test]
    fn sign_refuses_words_no_reader_would_understand() {
        let sign = |payload| sign(&draft(Some(core()), &payload), &key(1), [0; 32]);
        let base = Note::default();
        for payload in [
            Payload::Note(Note {
                refs: vec![(Rel::See, 0)],
                ..base.clone()
            }),
            Payload::Note(Note {
                saved_at: Some(1),
                ..base.clone()
            }),
            Payload::Note(Note {
                entered: Some(Late::Late),
                written_by: vec![("person".into(), "cleo".into())],
                ..base.clone()
            }),
            Payload::Identity(vec![]),
        ] {
            let err = sign(payload).unwrap_err();
            assert_eq!(err, Error::Form("its words are not in the known form"));
        }
        let err = sign(Payload::Note(Note {
            entered: Some(Late::Late),
            saved_at: Some(TIME_MAX + 1),
            ..base
        }));
        let not_canonical = Error::Form("its words are not canonical JSON");
        assert_eq!(err, Err(not_canonical));
    }

    #[test]
    fn sign_refuses_a_time_no_reader_takes() {
        let payload = note("n");
        let at = |created_at| {
            let d = Draft {
                created_at,
                ..draft(Some(core()), &payload)
            };
            sign(&d, &key(1), [0; 32]).map(|(id, _)| id)
        };
        assert!(at(TIME_MAX).is_ok());
        let err = Error::Form("its time is out of range");
        assert_eq!(at(TIME_MAX + 1), Err(err));
    }

    #[test]
    fn a_note_can_have_255_parents() {
        let payload = note("n");
        let parents: Vec<Id> = (0..255).map(|i| Id([i; 32])).collect();
        let d = Draft {
            parents: parents.clone(),
            ..draft(Some(core()), &payload)
        };
        let (_, entry) = sign(&d, &key(1), [0; 32]).unwrap();
        assert_eq!(entry.check(&core()).unwrap().1.parents, parents);
    }
}
