//! Sealing: what a server is given in place of an entry.
//!
//! An [`Envelope`] has these fields, with integers in big-endian:
//!
//! | Size | Field |
//! |---|---|
//! | 1 | form: 1 whole, 2 payload dropped |
//! | 4 | epoch: the number of the core's key |
//! | 32 | entry id |
//! | 64 | the entry's own signature |
//! | 64 | sealer's signature |
//! | 2 | length of the header part |
//! | … | header part |
//! | 4 | length of the payload part, also after it was dropped |
//! | … | form 1: the payload part. Form 2: its hash, 32 bytes. |
//!
//! ```text
//! header part  = 01 ‖ nonce (12) ‖ AES-256-GCM(header ‖ words) with tag (16)
//! payload part = 01 ‖ salt (32) ‖ nonce (12) ‖ AES-256-GCM(blinder ‖ payload) with tag (16)
//!            or 02 ‖ length (2) ‖ wrapped data key ‖ nonce (12) ‖ AES-256-GCM(blinder ‖ payload) with tag (16)
//! ```
//!
//! The payload part holds the words of the kinds that may lose them, and the
//! server can drop it. The words of every other kind are in the header part, so
//! nobody can make a server withhold an entry the others are judged by.
//!
//! The first byte of a part is its algorithm. 01 derives the part's key from
//! the epoch key, with the entry id or the salt. 02 is a random data key for
//! one entry, wrapped by the epoch key, or by a KMS in a form this version does
//! not open. This version reads both and writes 01.

use crate::entry::verify;
use crate::{id_of, Body, Entry, Error, Header, Id, Kind, PAYLOAD_MAX, SMALL_MAX};
use crate::{
    ENVELOPE, EPOCH_KEY, HEADER_KEY, PAYLOAD_KEY, PAYLOAD_PART, REGISTER, SEALED_HEADER,
    SEALED_PAYLOAD, SHARE, WRAPPED_DATA_KEY, WRAPPED_EPOCH_KEY,
};
use crag_crypto::aead::Key;
use crag_crypto::ed25519::SigningKey;
use crag_crypto::{hkdf_sha256, sha256, Domain, Message, Secret};

/// The algorithms of a sealed part.
const DERIVED: u8 = 1;
const WRAPPED: u8 = 2;

const SALT: usize = 32;
/// A nonce and a tag: what sealing adds to a text.
const SEAL: usize = 12 + 16;
/// A data key wrapped by an epoch key, and the longest form a KMS may give one.
const WRAPPED_KEY: usize = SEAL + 32;
const WRAPPED_KEY_MAX: usize = 1024;

/// The fields of an envelope without its two parts.
const FIXED: usize = 1 + 4 + 32 + 64 + 64 + 2 + 4;
/// A header with 255 parents, and the words of a kind that has them there.
const HEADER_PART_MAX: usize = 1 + SEAL + Header::MAX + 32 + SMALL_MAX;
const PAYLOAD_PART_MAX: usize = 1 + 2 + WRAPPED_KEY_MAX + SEAL + 32 + PAYLOAD_MAX;
/// The most bytes in an envelope.
pub const ENVELOPE_MAX: usize = FIXED + HEADER_PART_MAX + PAYLOAD_PART_MAX;

const CUT_SHORT: Error = Error::Form("its envelope is cut short");
const MALFORMED: Error = Error::Form("its envelope is malformed");
const LATER: Error = Error::Form("sealed in a way this crag does not know");
const MISPLACED: Error = Error::Form("its words are in the wrong part of its envelope");

/// A sealed entry, as a server keeps it. It shows the entry's id and signature,
/// the epoch and the sizes. Which core it is of and who sealed it go with the
/// request that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub form: Form,
    /// The number of the core's key it is sealed with.
    pub epoch: u32,
    pub id: Id,
    /// The entry's own signature.
    pub signature: [u8; 64],
    pub sealer_signature: [u8; 64],
    /// The header part.
    pub header: Vec<u8>,
    /// The length of the payload part, also after it was dropped.
    pub payload_len: u32,
    /// The payload part, or its hash once it was dropped.
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Whole,
    /// The payload part was dropped, and its 32-byte hash is in its place.
    Dropped,
}

impl Envelope {
    /// Panics with a header part longer than [`seal`] makes and
    /// [`Envelope::read`] takes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let form = match self.form {
            Form::Whole => 1,
            Form::Dropped => 2,
        };
        let header_len = u16::try_from(self.header.len()).expect("a header part is short");
        [
            &[form][..],
            &self.epoch.to_be_bytes(),
            &self.id.0,
            &self.signature,
            &self.sealer_signature,
            &header_len.to_be_bytes(),
            &self.header,
            &self.payload_len.to_be_bytes(),
            &self.payload,
        ]
        .concat()
    }

    /// The first envelope in `bytes`, and what follows it. Refuses one with a
    /// part no entry needs before it copies anything.
    pub fn read(bytes: &[u8]) -> Result<(Envelope, &[u8]), Error> {
        let mut rest = bytes;
        let form = match take(&mut rest)? {
            [1] => Form::Whole,
            [2] => Form::Dropped,
            _ => return Err(MALFORMED),
        };
        let epoch = u32::from_be_bytes(take(&mut rest)?);
        let id = Id(take(&mut rest)?);
        let signature = take(&mut rest)?;
        let sealer_signature = take(&mut rest)?;
        let header_len = u16::from_be_bytes(take(&mut rest)?);
        let header = part(&mut rest, header_len.into())?;
        let payload_len = u32::from_be_bytes(take(&mut rest)?);
        let whole = payload_len as usize;
        if header.len() > HEADER_PART_MAX || whole > PAYLOAD_PART_MAX {
            return Err(MALFORMED);
        }
        let payload = match form {
            Form::Whole => part(&mut rest, whole)?,
            Form::Dropped => part(&mut rest, 32)?,
        };
        let envelope = Envelope {
            form,
            epoch,
            id,
            signature,
            sealer_signature,
            header: header.to_vec(),
            payload_len,
            payload: payload.to_vec(),
        };
        Ok((envelope, rest))
    }

    /// Whether `sealer` made this envelope, for this core. A server has nothing
    /// else to go by. A member also has the entry's own signature, which
    /// [`open`] checks.
    pub fn check(&self, core: &Id, sealer: &[u8; 32]) -> Result<(), Error> {
        self.signed(core, sealer, |message| {
            verify(sealer, message, &self.sealer_signature)
        })
    }

    /// Drops the payload part and keeps its hash, so the sealer's signature
    /// still verifies. The words of an entry others are judged by are not in
    /// that part, and stay.
    pub fn drop_payload(&mut self) {
        self.payload = self.payload_hash();
        self.form = Form::Dropped;
    }

    /// How many bytes at the start of the payload part are its algorithm and
    /// its salt or wrapped key, without which nobody opens the rest. 0 when
    /// there is no payload part.
    pub fn key_len(&self) -> Result<usize, Error> {
        match self.form {
            Form::Whole if !self.payload.is_empty() => key_len(&self.payload),
            _ => Ok(0),
        }
    }

    /// The hash of the payload part, also after that was dropped: what is in
    /// its place then, and what the sealer's signature is over.
    pub fn payload_hash(&self) -> Vec<u8> {
        match self.form {
            Form::Whole => sha256(PAYLOAD_PART.over(&[&self.payload])).to_vec(),
            Form::Dropped => self.payload.clone(),
        }
    }

    /// Calls `f` with what the sealer signs.
    fn signed<T>(&self, core: &Id, sealer: &[u8; 32], f: impl FnOnce(Message<'_>) -> T) -> T {
        f(ENVELOPE.over(&[
            &core.0,
            &self.id.0,
            &self.signature,
            sealer,
            &self.epoch.to_be_bytes(),
            &self.header,
            &self.payload_len.to_be_bytes(),
            &self.payload_hash(),
        ]))
    }
}

/// The first `N` bytes of `rest`, which then starts after them.
fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], Error> {
    let (first, after) = rest.split_first_chunk().ok_or(CUT_SHORT)?;
    *rest = after;
    Ok(*first)
}

/// The next `len` bytes of `rest`, which then starts after them.
fn part<'a>(rest: &mut &'a [u8], len: usize) -> Result<&'a [u8], Error> {
    let (first, after) = rest.split_at_checked(len).ok_or(CUT_SHORT)?;
    *rest = after;
    Ok(first)
}

/// [`Envelope::key_len`] for a payload part that is there.
fn key_len(part: &[u8]) -> Result<usize, Error> {
    let len = match *part {
        [DERIVED, ..] => 1 + SALT,
        [WRAPPED, high, low, ..] => match usize::from(u16::from_be_bytes([high, low])) {
            wrapped @ 0..=WRAPPED_KEY_MAX => 3 + wrapped,
            _ => return Err(MALFORMED),
        },
        _ => return Err(LATER),
    };
    if part.len() < len {
        return Err(CUT_SHORT);
    }
    Ok(len)
}

/// Seals an entry that passed [`Entry::check`] with the core's key number
/// `epoch`. `salt` is 32 random bytes for this entry alone. It is not used for
/// one that has no payload part.
pub fn seal(
    core: &Id,
    e: &Entry,
    epoch: u32,
    epoch_key: &[u8; 32],
    salt: [u8; 32],
    sealer: &SigningKey,
) -> Result<Envelope, Error> {
    let header = Header::from_bytes(&e.header)?;
    let id = id_of(&e.header);
    header.is_of(&id, core)?;
    e.words_in_form(header.kind)?;
    let words = match &e.body {
        Some(body) => [&body.blinder, body.payload.as_slice()].concat(),
        None => Vec::new(),
    };
    let to = Sealing {
        core,
        id: &id,
        epoch,
        epoch_key,
    };
    let none: &[u8] = &[];
    let (inside, apart) = if Kind::may_lose_words(header.kind) {
        (none, words.as_slice())
    } else {
        (words.as_slice(), none)
    };
    let header = to.header_part(&e.header, inside)?;
    let payload = to.payload_part(apart, salt)?;
    Ok(to.envelope(e.signature, header, payload, sealer))
}

/// The entry in an envelope, checked as [`Entry::check`] does: its words are
/// gone if the payload part was dropped. The epoch key is the one the envelope
/// names. [`Envelope::check`] says who sealed it.
pub fn open(core: &Id, env: &Envelope, epoch_key: &[u8; 32]) -> Result<Entry, Error> {
    let to = Sealing {
        core,
        id: &env.id,
        epoch: env.epoch,
        epoch_key,
    };
    let opened = to.open_header(&env.header)?;
    let (header, inside) = Header::split_from(opened.expose())?;
    if id_of(header) != env.id {
        return Err(Error::Form("its envelope names another entry"));
    }
    let apart = Kind::may_lose_words(Header::from_bytes(header)?.kind);
    if (apart && !inside.is_empty()) || (!apart && env.payload_len > 0) {
        return Err(MISPLACED);
    }
    let opened;
    let words = if !inside.is_empty() {
        Some(inside)
    } else if env.form == Form::Whole && !env.payload.is_empty() {
        opened = to.open_payload(&env.payload)?;
        Some(opened.expose().as_slice())
    } else {
        None
    };
    let body = match words.map(|w| w.split_first_chunk()) {
        None => None,
        Some(Some((blinder, payload))) => Some(Body {
            blinder: *blinder,
            payload: payload.to_vec(),
        }),
        Some(None) => return Err(Error::Form("its blinder is not 32 bytes")),
    };
    let entry = Entry {
        header: header.to_vec(),
        signature: env.signature,
        body,
    };
    entry.check(core)?;
    Ok(entry)
}

/// Where a sealed part belongs, and the key it is sealed with.
struct Sealing<'a> {
    core: &'a Id,
    id: &'a Id,
    epoch: u32,
    epoch_key: &'a [u8; 32],
}

impl Sealing<'_> {
    /// Calls `f` with what every sealed part of the entry is bound to.
    fn bound<T>(&self, f: impl FnOnce(&[&[u8]]) -> T) -> T {
        f(&[&self.core.0, &self.id.0, &self.epoch.to_be_bytes()])
    }

    /// The key of the header part: one for each entry and epoch.
    fn header_key(&self) -> Key {
        let info = [&self.core.0[..], &self.epoch.to_be_bytes()];
        derived(self.epoch_key, &self.id.0, HEADER_KEY.over(&info))
    }

    /// The key of a payload part with this salt.
    fn payload_key(&self, salt: &[u8]) -> Key {
        self.bound(|at| derived(self.epoch_key, salt, PAYLOAD_KEY.over(at)))
    }

    fn header_part(&self, header: &[u8], words: &[u8]) -> Result<Vec<u8>, Error> {
        let text = [header, words].concat();
        let sealed = self.bound(|at| self.header_key().seal(SEALED_HEADER, at, &text))?;
        Ok([&[DERIVED], sealed.as_slice()].concat())
    }

    /// Empty for an entry that has no words to put there.
    fn payload_part(&self, words: &[u8], salt: [u8; SALT]) -> Result<Vec<u8>, Error> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let key = self.payload_key(&salt);
        let sealed = self.bound(|at| key.seal(SEALED_PAYLOAD, at, words))?;
        Ok([&[DERIVED], salt.as_slice(), &sealed].concat())
    }

    /// The envelope around the parts, signed.
    fn envelope(
        &self,
        signature: [u8; 64],
        header: Vec<u8>,
        payload: Vec<u8>,
        sealer: &SigningKey,
    ) -> Envelope {
        let mut envelope = Envelope {
            form: Form::Whole,
            epoch: self.epoch,
            id: *self.id,
            signature,
            sealer_signature: [0; 64],
            header,
            payload_len: u32::try_from(payload.len()).expect("a payload part is short"),
            payload,
        };
        let public = sealer.verifying_key();
        envelope.sealer_signature =
            envelope.signed(self.core, public.as_bytes(), |message| sealer.sign(message));
        envelope
    }

    fn open_header(&self, part: &[u8]) -> Result<Secret<Vec<u8>>, Error> {
        let [DERIVED, sealed @ ..] = part else {
            return Err(LATER);
        };
        self.opened(&self.header_key(), SEALED_HEADER, sealed)
    }

    fn open_payload(&self, part: &[u8]) -> Result<Secret<Vec<u8>>, Error> {
        let (key, sealed) = part.split_at(key_len(part)?);
        let key = match key {
            [DERIVED, salt @ ..] => self.payload_key(salt),
            // The form a KMS gives a wrapped key is only for that KMS to open.
            [_, _, _, wrapped @ ..] if wrapped.len() == WRAPPED_KEY => {
                let epoch_key = Key::new(self.epoch_key);
                let data_key = self.opened(&epoch_key, WRAPPED_DATA_KEY, wrapped)?;
                Key::new(bytes32(&data_key)?)
            }
            _ => return Err(LATER),
        };
        self.opened(&key, SEALED_PAYLOAD, sealed)
    }

    fn opened(&self, key: &Key, domain: Domain, sealed: &[u8]) -> Result<Secret<Vec<u8>>, Error> {
        self.bound(|at| key.open(domain, at, sealed))
            .map_err(|_| Error::Sealed)
    }
}

fn derived(secret: &[u8; 32], salt: &[u8], info: Message<'_>) -> Key {
    Key::new(hkdf_sha256(secret, salt, info).expose())
}

fn bytes32(key: &Secret<Vec<u8>>) -> Result<&[u8; 32], Error> {
    key.expose()
        .as_slice()
        .try_into()
        .map_err(|_| Error::Sealed)
}

/// Wraps the core's key number `epoch` for the member with this label, under
/// the secret their invite gave them. The result is 60 bytes, and a server can
/// keep it.
pub fn wrap_epoch(
    member: &[u8; 32],
    core: &Id,
    label: &str,
    epoch: u32,
    key: &[u8; 32],
) -> Result<Vec<u8>, Error> {
    let wrap = |by: Key, to: &[&[u8]]| by.seal(WRAPPED_EPOCH_KEY, to, key);
    Ok(for_member(member, core, label, epoch, wrap)?)
}

/// The 32 bytes [`wrap_epoch`] wrapped for the same member, core and epoch.
pub fn open_epoch(
    member: &[u8; 32],
    core: &Id,
    label: &str,
    epoch: u32,
    sealed: &[u8],
) -> Result<Secret<Vec<u8>>, Error> {
    let open = |by: Key, to: &[&[u8]]| by.open(WRAPPED_EPOCH_KEY, to, sealed);
    let key = for_member(member, core, label, epoch, open).map_err(|_| Error::Sealed)?;
    bytes32(&key)?;
    Ok(key)
}

/// Calls `f` with the key that wraps an epoch key for a member, and with what
/// the wrapped key is bound to.
fn for_member<T>(
    member: &[u8; 32],
    core: &Id,
    label: &str,
    epoch: u32,
    f: impl FnOnce(Key, &[&[u8]]) -> T,
) -> T {
    let to: [&[u8]; 3] = [&core.0, label.as_bytes(), &epoch.to_be_bytes()];
    f(derived(member, &[], EPOCH_KEY.over(&to)), &to)
}

/// Proves to the server at `address` that this key made the core, so that
/// nobody else can register it there. `token_hash` is the SHA-256 of the token
/// the owner will use.
pub fn prove_share(
    key: &SigningKey,
    core: &Id,
    name: &str,
    address: &str,
    token_hash: &[u8; 32],
) -> [u8; 64] {
    share(core, name, address, token_hash, |message| key.sign(message))
}

/// Checks what [`prove_share`] made against the header of the core's genesis
/// entry. Gives the core's id and its creator's key.
pub fn check_share(
    header: &[u8],
    signature: &[u8],
    name: &str,
    address: &str,
    token_hash: &[u8; 32],
) -> Result<(Id, [u8; 32]), Error> {
    let genesis = Header::from_bytes(header)?;
    if genesis.known() != Some(Kind::Genesis) || !genesis.links_in_form() {
        return Err(Error::Form("its header does not start a core"));
    }
    let core = id_of(header);
    share(&core, name, address, token_hash, |message| {
        verify(&genesis.writer, message, signature)
    })?;
    Ok((core, genesis.writer))
}

fn share<T>(
    core: &Id,
    name: &str,
    address: &str,
    token_hash: &[u8; 32],
    f: impl FnOnce(Message<'_>) -> T,
) -> T {
    f(SHARE.over(&[&core.0, name.as_bytes(), address.as_bytes(), token_hash]))
}

/// Proves to the server at `address` that this machine holds the key, so that nobody can
/// register someone else's. Another server that is given the proof gets nowhere with it.
pub fn prove_key(key: &SigningKey, core: &Id, address: &str, token_hash: &[u8; 32]) -> [u8; 64] {
    register(core, address, token_hash, |message| key.sign(message))
}

/// Checks what [`prove_key`] made.
pub fn check_key(
    key: &[u8; 32],
    signature: &[u8],
    core: &Id,
    address: &str,
    token_hash: &[u8; 32],
) -> Result<(), Error> {
    register(core, address, token_hash, |message| {
        verify(key, message, signature)
    })
}

fn register<T>(
    core: &Id,
    address: &str,
    token_hash: &[u8; 32],
    f: impl FnOnce(Message<'_>) -> T,
) -> T {
    f(REGISTER.over(&[&core.0, address.as_bytes(), token_hash]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{sign, Draft, Genesis, Note, Payload};
    use crag_crypto::encoding::unhex;
    use serde_json::Value;

    const KEY: [u8; 32] = [4; 32];

    fn signer(seed: u8) -> SigningKey {
        SigningKey::from_seed(&[seed; 32]).unwrap()
    }

    fn draft(core: Option<Id>, parents: Vec<Id>, payload: &Payload) -> Draft<'_> {
        let next = u32::from(core.is_some());
        Draft {
            core,
            seq: next,
            height: next,
            created_at: 1,
            prev: core.unwrap_or(Id::NONE),
            parents,
            behind: None,
            payload,
        }
    }

    /// A core, a note in it and the note's deletion.
    fn entries() -> (Id, Entry, Entry) {
        let genesis = Payload::Genesis(Genesis {
            name: "acme/backend".into(),
            label: "ana".into(),
        });
        let (core, _) = sign(&draft(None, vec![], &genesis), &signer(1), [1; 32]).unwrap();
        let note = Payload::Note(Note {
            story: "The deploy key is in the vault.".into(),
            note_type: "decision".into(),
            ..Note::default()
        });
        let note = draft(Some(core), vec![], &note);
        let (id, note) = sign(&note, &signer(1), [2; 32]).unwrap();
        let deletion = draft(Some(core), vec![id], &Payload::Deletion);
        let (_, deletion) = sign(&deletion, &signer(1), [3; 32]).unwrap();
        (core, note, deletion)
    }

    /// Seals with the words in whichever part they are given for, under any id.
    fn forced(core: &Id, id: Id, e: &Entry, inside: &[u8], apart: &[u8]) -> Envelope {
        let to = Sealing {
            core,
            id: &id,
            epoch: 3,
            epoch_key: &KEY,
        };
        let header = to.header_part(&e.header, inside).unwrap();
        let payload = to.payload_part(apart, [5; 32]).unwrap();
        to.envelope(e.signature, header, payload, &signer(2))
    }

    fn words(e: &Entry) -> Vec<u8> {
        let body = e.body.as_ref().unwrap();
        [&body.blinder, body.payload.as_slice()].concat()
    }

    /// The nonces are drawn when sealing, so the envelopes of `record.json`
    /// cannot be made whole here. AES-GCM gives one text for one key, nonce and
    /// message: a part that opens is the part sealing makes with that nonce.
    /// What goes around the parts is made again.
    #[test]
    fn the_fixed_envelopes_are_made_again_from_their_parts() {
        let record: Value =
            serde_json::from_str(include_str!("../tests/vectors/record.json")).unwrap();
        let bytes = |v: &Value| unhex(v.as_str().unwrap()).unwrap();
        let bytes32 = |v: &Value| <[u8; 32]>::try_from(bytes(v)).unwrap();
        let core = Id(bytes32(&record["entries"][0]["id"]));
        let envelopes = record["envelopes"].as_array().unwrap();
        for v in envelopes {
            let whole = bytes(&v["whole"]);
            let (envelope, rest) = Envelope::read(&whole).unwrap();
            assert!(rest.is_empty());
            let to = Sealing {
                core: &core,
                id: &envelope.id,
                epoch: v["epoch"].as_u64().unwrap() as u32,
                epoch_key: &bytes32(&v["epoch_key"]),
            };
            let nonce = |v: &Value| bytes(v);
            assert_eq!(envelope.header[1..13], nonce(&v["header_nonce"]));
            assert!(to.open_header(&envelope.header).is_ok());
            let start = match v["algorithm"].as_u64() {
                Some(1) => [vec![1], bytes(&v["salt"]), nonce(&v["payload_nonce"])].concat(),
                Some(2) => [vec![2, 0, 60], nonce(&v["data_key_nonce"])].concat(),
                _ => Vec::new(),
            };
            assert!(envelope.payload.starts_with(&start));
            if !start.is_empty() {
                assert!(to.open_payload(&envelope.payload).is_ok());
            }
            let sealer = record["keys"][v["sealer"].as_str().unwrap()]["seed"].clone();
            let sealer = SigningKey::from_seed(&bytes32(&sealer)).unwrap();
            let (signature, header) = (envelope.signature, envelope.header.clone());
            let again = to.envelope(signature, header, envelope.payload.clone(), &sealer);
            assert!(again.to_bytes() == whole);
        }
        assert_eq!(envelopes.len(), 3);
    }

    #[test]
    fn words_in_the_other_part_are_refused() {
        let (core, note, deletion) = entries();
        for (e, apart) in [(&note, true), (&deletion, false)] {
            let (id, words) = (id_of(&e.header), words(e));
            let right: [&[u8]; 2] = if apart { [&[], &words] } else { [&words, &[]] };
            let env = forced(&core, id, e, right[0], right[1]);
            assert_eq!(open(&core, &env, &KEY).as_ref(), Ok(e));
            let env = forced(&core, id, e, right[1], right[0]);
            assert!(env
                .check(&core, signer(2).verifying_key().as_bytes())
                .is_ok());
            assert_eq!(open(&core, &env, &KEY), Err(MISPLACED));
            // In both, and in neither.
            let env = forced(&core, id, e, &words, &words);
            assert_eq!(open(&core, &env, &KEY), Err(MISPLACED));
            let env = forced(&core, id, e, &[], &[]);
            let opened = open(&core, &env, &KEY);
            match apart {
                true => assert_eq!(opened.unwrap().body, None),
                false => assert_eq!(opened, Err(Error::Missing)),
            }
        }
    }

    #[test]
    fn an_envelope_shows_the_id_of_what_is_in_it() {
        let (core, note, deletion) = entries();
        let env = forced(&core, id_of(&deletion.header), &note, &[], &words(&note));
        let err = Error::Form("its envelope names another entry");
        assert_eq!(open(&core, &env, &KEY), Err(err));
    }

    #[test]
    fn what_is_sealed_is_checked_like_any_entry() {
        let (core, note, deletion) = entries();
        let id = id_of(&note.header);
        // Words that are not the ones signed, no room for a blinder, and a
        // signature that is not the writer's.
        let other = words(&deletion);
        let env = forced(&core, id, &note, &[], &other);
        assert_eq!(open(&core, &env, &KEY), Err(Error::Words));
        let env = forced(&core, id, &note, &[], &other[..31]);
        let err = Error::Form("its blinder is not 32 bytes");
        assert_eq!(open(&core, &env, &KEY), Err(err));
        let mut unsigned = note.clone();
        unsigned.signature = deletion.signature;
        let env = forced(&core, id, &unsigned, &[], &words(&note));
        assert_eq!(open(&core, &env, &KEY), Err(Error::Signature));
        // A header part with no room for a header.
        let mut short = note.clone();
        short.header.truncate(147);
        let env = forced(&core, id, &short, &[], &[]);
        let err = Error::Form("its header is malformed");
        assert_eq!(open(&core, &env, &KEY), Err(err));
    }

    #[test]
    fn an_epoch_key_is_32_bytes() {
        let core = Id([1; 32]);
        for size in [0, 31, 32, 33] {
            let wrap = |by: Key, to: &[&[u8]]| by.seal(WRAPPED_EPOCH_KEY, to, &vec![4; size]);
            let wrapped = for_member(&KEY, &core, "ben", 1, wrap).unwrap();
            let opened = open_epoch(&KEY, &core, "ben", 1, &wrapped);
            assert_eq!(opened.is_ok(), size == 32, "{size}");
        }
    }

    #[test]
    fn a_later_way_to_seal_is_named_as_that() {
        let (core, note, _) = entries();
        let env = forced(&core, id_of(&note.header), &note, &[], &words(&note));
        let opened = |change: &dyn Fn(&mut Envelope)| {
            let mut env = env.clone();
            change(&mut env);
            (open(&core, &env, &KEY), env.key_len())
        };
        let (header, len) = opened(&|env| env.header[0] = 3);
        assert_eq!((header, len), (Err(LATER), Ok(33)));
        assert_eq!(opened(&|env| env.header.clear()).0, Err(LATER));
        let payload = opened(&|env| env.payload[0] = 3);
        assert_eq!(payload, (Err(LATER), Err(LATER)));
        // A data key in the form a KMS gives it: a server stores it, and this
        // crag does not open it.
        let wrapped = |len: usize| {
            let size = u16::try_from(len).unwrap().to_be_bytes();
            [&[2], size.as_slice(), &vec![7; len], &[0; 60]].concat()
        };
        for len in [0, 59, 61, 1024] {
            let kms = opened(&|env| env.payload = wrapped(len));
            assert_eq!(kms, (Err(LATER), Ok(3 + len)), "{len}");
        }
        let longer = opened(&|env| env.payload = wrapped(1025));
        assert_eq!(longer, (Err(MALFORMED), Err(MALFORMED)));
        for (cut, known) in [(1, LATER), (2, LATER), (3, CUT_SHORT), (62, CUT_SHORT)] {
            let short = opened(&|env| env.payload = wrapped(60)[..cut].to_vec());
            assert_eq!(short.0.unwrap_err(), known, "{cut}");
            assert_eq!(short.1.unwrap_err(), known, "{cut}");
        }
        let short = opened(&|env| env.payload.truncate(32));
        assert_eq!(short, (Err(CUT_SHORT), Err(CUT_SHORT)));
    }

    #[test]
    fn a_part_above_its_limit_is_refused() {
        assert_eq!(HEADER_PART_MAX, 12_465);
        assert_eq!(PAYLOAD_PART_MAX, PAYLOAD_MAX + 1_087);
        assert_eq!(ENVELOPE_MAX, 1_062_299);
        let (core, note, _) = entries();
        let env = forced(&core, id_of(&note.header), &note, &[], &words(&note));
        let sized = |header: usize, payload: usize| Envelope {
            header: vec![0; header],
            payload_len: payload as u32,
            payload: vec![0; payload],
            ..env.clone()
        };
        let largest = sized(HEADER_PART_MAX, PAYLOAD_PART_MAX);
        let bytes = largest.to_bytes();
        assert_eq!(bytes.len(), ENVELOPE_MAX);
        assert!(Envelope::read(&bytes).unwrap().0 == largest);
        for (header, payload) in [(HEADER_PART_MAX + 1, 0), (0, PAYLOAD_PART_MAX + 1)] {
            let bytes = sized(header, payload).to_bytes();
            assert_eq!(Envelope::read(&bytes), Err(MALFORMED));
        }
        // The length of a part that was dropped is still the length it had.
        let mut dropped = sized(0, PAYLOAD_PART_MAX + 1);
        dropped.drop_payload();
        assert_eq!(Envelope::read(&dropped.to_bytes()), Err(MALFORMED));
    }
}
