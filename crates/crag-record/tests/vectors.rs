//! The format against fixed vectors, through the public API.
//!
//! The files in `vectors/` were made by a separate implementation in Python,
//! before this one. `record.json` and `sample.jsonl` are one whole core, `asks.json`
//! is a smaller one, and `refused.json` holds exports with one thing wrong in each.

mod common;

use common::{read, read_alone, refused, SAMPLE};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{hex, unhex};
use crag_crypto::{sha256, Message};
use crag_record::seal::{
    check_key, check_share, open, open_epoch, prove_key, prove_share, seal, wrap_epoch, Envelope,
};
use crag_record::{
    json, leaf, line, sign, signed_by, Body, Draft, Entry, Error, Genesis, Header, Id, Kind, Late,
    LetIn, Link, Note, Payload, Place, Rel, Role,
};
use serde_json::Value;

const RECORD: &str = include_str!("vectors/record.json");
const ASKS: &str = include_str!("vectors/asks.json");

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap()
}

fn number(value: &Value, field: &str) -> u64 {
    value[field].as_u64().unwrap()
}

fn bytes<const N: usize>(value: &Value, field: &str) -> [u8; N] {
    unhex(text(value, field)).unwrap().try_into().unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn kind(name: &str) -> Kind {
    match name {
        "genesis" => Kind::Genesis,
        "writer" => Kind::Writer,
        "writer_removed" => Kind::WriterRemoved,
        "note" => Kind::Note,
        "relation" => Kind::Relation,
        "deletion" => Kind::Deletion,
        "identity" => Kind::Identity,
        "ask" => Kind::Ask,
        other => panic!("{other}"),
    }
}

fn made() -> Vec<(Id, Entry)> {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    made_of(&record, list(&record["entries"]))
}

/// Signs every one of these entries from what it is made of, and compares each
/// with what the other implementation made.
fn made_of(record: &Value, entries: &[Value]) -> Vec<(Id, Entry)> {
    let mut made: Vec<(Id, Entry)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let key = &record["keys"][text(e, "key")];
        let signer = SigningKey::from_seed(&bytes(key, "seed")).unwrap();
        assert_eq!(*signer.verifying_key().as_bytes(), bytes(key, "public"));

        let parents: Vec<Id> = list(&e["parents"])
            .iter()
            .map(|n| made[n.as_u64().unwrap() as usize].0)
            .collect();
        let behind = number(e, "behind") as usize;
        let words = json::decode(text(e, "payload").as_bytes()).unwrap();
        let payload = Payload::read(kind(text(e, "kind")), &words, parents.len()).unwrap();
        let draft = Draft {
            core: made.first().map(|genesis| genesis.0),
            seq: number(e, "seq") as u32,
            height: number(e, "height") as u32,
            created_at: number(e, "created_at"),
            prev: match e["prev"].as_u64() {
                Some(n) => made[n as usize].0,
                None => Id::NONE,
            },
            behind: (behind > 0).then(|| parents[behind - 1]),
            parents,
            payload: &payload,
        };
        let (id, entry) = sign(&draft, &signer, bytes(e, "blinder")).unwrap();
        assert_eq!(hex(&entry.header), text(e, "header"), "entry {i}");
        assert_eq!(hex(&entry.header[114..146]), text(e, "commitment"));
        assert_eq!(id.to_string(), text(e, "id"), "entry {i}");
        assert_eq!(hex(&entry.signature), text(e, "signature"), "entry {i}");
        let body = entry.body.as_ref().unwrap();
        assert_eq!(body.payload, text(e, "payload").as_bytes(), "entry {i}");
        made.push((id, entry));
    }
    made
}

#[test]
fn the_sample_core_is_made_byte_for_byte() {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let mut entries: Vec<(Place, Entry)> = Vec::new();
    for (i, (id, mut entry)) in made().into_iter().enumerate() {
        let height = number(&record["entries"][i], "height") as u32;
        if list(&record["without_words"]).contains(&i.into()) {
            entry.body = None;
        }
        entries.push((Place { height, id }, entry));
    }
    entries.sort_by_key(|(place, _)| *place);
    let core = entries[0].0.id;
    let mut file = line::write_head(&core).into_bytes();
    for (_, entry) in &entries {
        file.push(b'\n');
        file.extend(line::write(entry));
    }
    file.push(b'\n');
    assert_eq!(file.iter().filter(|b| **b == b'\n').count(), 18);
    assert_eq!(
        hex(&sha256(Message::external(&file))),
        "56eb54cf8ad899bca93836cb31584906efaf151a6cd5fc04d36dc26a64edd141"
    );
    assert!(file == SAMPLE);
    assert!(read(SAMPLE).unwrap() == entries);
}

#[test]
fn the_asks_are_made_byte_for_byte() {
    let asks: Value = serde_json::from_str(ASKS).unwrap();
    let entries = list(&asks["entries"]);
    // The last ones break a rule, and nothing here can make one that does.
    let good = asks["not_understood"][0].as_u64().unwrap() as usize;
    let made = made_of(&asks, &entries[..good]);
    let kinds: Vec<&str> = entries.iter().map(|e| text(e, "kind")).collect();
    assert_eq!(kinds[good - 3..good], ["ask"; 3]);
    let file = read(text(&asks, "file").as_bytes()).unwrap();
    assert_eq!(file.len(), entries.len());
    let bare = list(&asks["without_words"]);
    for (i, (id, mut entry)) in made.into_iter().enumerate() {
        if bare.contains(&i.into()) {
            entry.body = None;
        }
        assert!(file.iter().any(|(at, read)| at.id == id && *read == entry));
    }
}

/// The README works out one entry by hand. It is the first of these.
#[test]
fn the_readme_shows_the_first_entry() {
    let readme: String = include_str!("../README.md").split_whitespace().collect();
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let first = &record["entries"][0];
    let shown = [
        "header",
        "blinder",
        "payload",
        "signature",
        "commitment",
        "id",
    ];
    for field in shown {
        assert!(readme.contains(text(first, field)), "{field}");
    }
    assert!(readme.contains(text(&record["keys"]["ana"], "public")));
    assert!(readme.contains(text(&record, "sample_sha256")));
}

#[test]
fn a_bad_export_is_refused_at_its_line_for_its_reason() {
    let cases = refused();
    for case in &cases {
        let got = read_alone(&case.file).map(|entries| entries.len());
        assert_eq!(got.as_ref(), Err(&case.why), "{}", case.case);
    }
    assert_eq!(cases.len(), 54);
}

/// Every byte of an entry is changed to every other value.
#[test]
fn every_changed_byte_is_refused() {
    let made = made();
    let core = made[0].0;
    // A note that has one parent and is the shortest with words.
    let entry = &made[13].1;
    assert!(entry.check(&core).is_ok());

    let parts: [fn(&mut Entry) -> &mut [u8]; 4] = [
        |e| &mut e.header,
        |e| &mut e.signature,
        |e| &mut e.body.as_mut().unwrap().blinder,
        |e| &mut e.body.as_mut().unwrap().payload,
    ];
    for part in parts {
        let mut changed = entry.clone();
        for at in 0..part(&mut changed).len() {
            for by in 1..=255 {
                part(&mut changed)[at] ^= by;
                assert!(changed.check(&core).is_err(), "byte {at} by {by}");
                part(&mut changed)[at] ^= by;
            }
        }
        assert!(changed == *entry);
    }
}

/// One bit of every byte, in an entry of every kind, with links and without.
#[test]
fn every_kind_is_damaged_by_one_bit() {
    let made = made();
    let core = made[0].0;
    for (_, entry) in &made {
        assert!(entry.check(&core).is_ok());
        for at in 0..entry.header.len() {
            let mut changed = entry.clone();
            changed.header[at] ^= 1 << (at % 8);
            assert!(changed.check(&core).is_err());
        }
        for at in 0..entry.body.as_ref().unwrap().payload.len() {
            let mut changed = entry.clone();
            changed.body.as_mut().unwrap().payload[at] ^= 1 << (at % 8);
            assert!(changed.check(&core).is_err());
        }
    }
}

#[test]
fn a_missing_or_added_byte_is_refused() {
    let made = made();
    let core = made[0].0;
    let entry = &made[2].1;
    let changes: [fn(&mut Entry); 6] = [
        |e| e.header.truncate(e.header.len() - 1),
        |e| e.header.truncate(147),
        |e| e.header.clear(),
        |e| e.header.push(0),
        |e| e.body.as_mut().unwrap().payload.truncate(1),
        |e| e.body.as_mut().unwrap().payload.push(b' '),
    ];
    for change in changes {
        let mut changed = entry.clone();
        change(&mut changed);
        assert!(changed.check(&core).is_err());
    }
}

/// The words of one entry under the header of another.
#[test]
fn words_do_not_move_to_another_entry() {
    let made = made();
    let mut entry = made[6].1.clone();
    entry.body = made[7].1.body.clone();
    assert_eq!(entry.check(&made[0].0), Err(Error::Words));
}

/// The bytes an entry has beyond the text itself: signed, and as a line.
fn beyond(entry: &Entry, text: &[&str]) -> (usize, usize) {
    let text: usize = text.iter().map(|t| t.len()).sum();
    let Body { blinder, payload } = entry.body.as_ref().unwrap();
    let signed = entry.header.len() + entry.signature.len() + blinder.len() + payload.len();
    let line = line::write(entry).len() + 1;
    (signed - text, line - text)
}

/// What the record costs is part of the format: at most 600 bytes a note.
#[test]
fn an_entry_costs_what_the_format_says() {
    let key = SigningKey::from_seed(&[1; 32]).unwrap();
    let signed = |payload: &Payload, parents: u8| {
        let genesis = matches!(payload, Payload::Genesis(_));
        let draft = Draft {
            core: (!genesis).then_some(Id([1; 32])),
            seq: u32::from(!genesis),
            height: u32::from(!genesis),
            created_at: 1766400000000000,
            prev: if genesis { Id::NONE } else { Id([1; 32]) },
            parents: (1..=parents).map(|i| Id([i; 32])).collect(),
            behind: None,
            payload,
        };
        sign(&draft, &key, [7; 32]).unwrap().1
    };
    let link = |kind: &str, name: &str| Link {
        kind: kind.into(),
        name: name.into(),
        vouched: None,
    };

    let said = [
        "The deploy key is in the vault",
        "Ask Ana for read access.",
        "deploy.key",
        "ops",
    ];
    let note = Note {
        headline: Some(said[0].into()),
        story: said[1].into(),
        subject: Some(said[2].into()),
        tags: Some(said[3].into()),
        note_type: "decision".into(),
        project: Some("backend".into()),
        chain: vec![
            link("agent", "claude-code"),
            link("session", "7f3c2a10-1b2c-4d5e-8f90-a1b2c3d4e5f6"),
        ],
        ..Note::default()
    };
    let migrated = Note {
        entered: Some(Late::Migration),
        saved_at: Some(1766400003000000),
        ..note.clone()
    };
    let cost = |note: Note, parents| beyond(&signed(&Payload::Note(note), parents), &said);
    assert_eq!(cost(note.clone(), 1), (448, 569));
    let entry = signed(&Payload::Note(note.clone()), 1);
    let Body { blinder, payload } = entry.body.as_ref().unwrap();
    let text: usize = said.iter().map(|text| text.len()).sum();
    let parts = [
        entry.header.len(),
        entry.signature.len() + blinder.len(),
        payload.len() - text,
    ];
    assert_eq!(parts, [180, 96, 172]);
    assert_eq!(cost(migrated.clone(), 1), (498, 619));
    assert_eq!(cost(note.clone(), 2).0, 448 + 32);
    assert!(cost(migrated, 4).0 <= 600);

    // A relation the note already links to, and one it does not.
    let related = |refs| Note {
        refs,
        ..note.clone()
    };
    let one = cost(related(vec![(Rel::Replaces, 0)]), 1).0;
    let two = cost(related(vec![(Rel::Replaces, 0), (Rel::BuildsOn, 1)]), 2).0;
    assert_eq!(one - 448, 24);
    assert!(two <= 600);

    let whole = |payload: Payload, parents| beyond(&signed(&payload, parents), &[]).0;
    assert_eq!(whole(Payload::Relation(Rel::Replaces), 2), 326);
    assert_eq!(whole(Payload::Relation(Rel::Replaces), 3), 358);
    assert_eq!(whole(Payload::Deletion, 1), 278);
    let identity = vec![link("person", "ana"), link("machine", "laptop")];
    let identity = whole(Payload::Identity(identity), 0);
    assert_eq!(identity, 293);
    let added = LetIn::Added {
        key: [1; 32],
        role: Role::Writer,
        label: "ben".into(),
    };
    let added = whole(Payload::Writer(added), 0);
    let continues = LetIn::Continues { key: [1; 32] };
    let continues = whole(Payload::Writer(continues), 0);
    assert_eq!((added, continues), (362, 336));
    // A member who joins is let in, takes the seat over and says who it is.
    assert!(added + continues + identity <= 1000);
    let genesis = Genesis {
        name: "acme/backend".into(),
        label: "laptop".into(),
    };
    assert_eq!(whole(Payload::Genesis(genesis), 0), 148 + 96 + 40);
}

// --- Sealing

/// The envelopes of `record.json`, with the core, what each is of, and the
/// words it takes to seal and open them.
struct Sealed {
    core: Id,
    entry: Entry,
    envelope: Envelope,
    sealer: SigningKey,
    epoch_key: [u8; 32],
    value: Value,
}

fn sealed() -> Vec<Sealed> {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let made = made();
    let each = list(&record["envelopes"]).iter().map(|v| {
        let whole = unhex(text(v, "whole")).unwrap();
        let sealer = &record["keys"][text(v, "sealer")];
        Sealed {
            core: made[0].0,
            entry: made[number(v, "entry") as usize].1.clone(),
            envelope: Envelope::read(&whole).unwrap().0,
            sealer: SigningKey::from_seed(&bytes(sealer, "seed")).unwrap(),
            epoch_key: bytes(v, "epoch_key"),
            value: v.clone(),
        }
    });
    each.collect()
}

/// What a member does with an envelope from a server.
fn received(
    bytes: &[u8],
    core: &Id,
    sealer: &[u8; 32],
    epoch_key: &[u8; 32],
) -> Result<Entry, Error> {
    let (envelope, rest) = Envelope::read(bytes)?;
    if !rest.is_empty() {
        return Err(Error::Form("there is more"));
    }
    envelope.check(core, sealer)?;
    open(core, &envelope, epoch_key)
}

/// The bytes of an entry as they are signed.
fn size(e: &Entry) -> usize {
    let words = e.body.as_ref().map_or(0, |b| 32 + b.payload.len());
    e.header.len() + 64 + words
}

#[test]
fn the_fixed_envelopes_open_to_their_entries() {
    let all = sealed();
    for s in &all {
        let sha = |bytes: &[u8]| hex(&sha256(Message::external(bytes)));
        let bytes = s.envelope.to_bytes();
        assert_eq!(hex(&bytes), text(&s.value, "whole"));
        assert_eq!(sha(&bytes), text(&s.value, "whole_sha256"));
        assert_eq!(
            bytes.len() - size(&s.entry),
            number(&s.value, "added") as usize
        );
        let by = *s.sealer.verifying_key().as_bytes();
        let opened = received(&bytes, &s.core, &by, &s.epoch_key);
        assert_eq!(opened.as_ref(), Ok(&s.entry));

        // Without its payload part a note has no words. Those of a deletion
        // are not there to be dropped.
        let mut dropped = s.envelope.clone();
        dropped.drop_payload();
        let bytes = dropped.to_bytes();
        let opened = received(&bytes, &s.core, &by, &s.epoch_key).unwrap();
        match s.value["dropped_sha256"].as_str() {
            Some(expected) => {
                assert_eq!(sha(&bytes), expected);
                assert_eq!(opened.body, None);
                assert_eq!(opened.header, s.entry.header);
            }
            None => assert_eq!(opened, s.entry),
        }
        dropped.drop_payload();
        assert_eq!(dropped.to_bytes(), bytes);
    }
    let key_len = |s: &Sealed| s.envelope.key_len().unwrap();
    assert_eq!(all.iter().map(key_len).collect::<Vec<_>>(), [33, 63, 0]);
    // What sealing adds: a note under each algorithm, and an entry whose words
    // are in the header part.
    let added = |s: &Sealed| s.envelope.to_bytes().len() - size(&s.entry);
    assert_eq!(all.iter().map(added).collect::<Vec<_>>(), [197, 227, 136]);
    let Envelope {
        header, payload, ..
    } = &all[0].envelope;
    let words = all[0].entry.body.as_ref().unwrap().payload.len();
    let parts = [
        header.len() - all[0].entry.header.len(),
        payload.len() - (32 + words),
    ];
    assert_eq!(parts, [29, 61]);
    assert_eq!(1 + 4 + 32 + 64 + 6 + 29 + 61, 197);
}

/// Every byte of an envelope is changed to every other value. The entry's own
/// signature and the seals alone refuse a change to anything but the sealer's
/// signature.
#[test]
fn every_changed_byte_of_an_envelope_is_refused() {
    let s = &sealed()[0];
    let by = *s.sealer.verifying_key().as_bytes();
    let whole = s.envelope.to_bytes();
    let change_at = |at: usize| {
        let mut changed = whole.clone();
        for value in 1..=255 {
            changed[at] = whole[at] ^ value;
            let got = received(&changed, &s.core, &by, &s.epoch_key);
            assert!(got.is_err(), "byte {at} by {value}");
        }
        if let Ok((envelope, [])) = Envelope::read(&changed) {
            let opened = open(&s.core, &envelope, &s.epoch_key);
            assert_eq!(opened.is_ok(), (101..165).contains(&at), "byte {at}");
        }
        assert!(Envelope::read(&whole[..at]).is_err());
    };
    // Each change takes a signature to refuse, and there are 122,655.
    std::thread::scope(|threads| {
        for first in 0..8 {
            let every_eighth = (first..whole.len()).step_by(8);
            threads.spawn(move || every_eighth.for_each(change_at));
        }
    });
}

#[test]
fn an_envelope_opens_only_where_it_belongs() {
    for s in sealed() {
        let by = *s.sealer.verifying_key().as_bytes();
        let other = Id([1; 32]);
        assert_eq!(s.envelope.check(&other, &by), Err(Error::Signature));
        assert_eq!(s.envelope.check(&s.core, &[9; 32]), Err(Error::Signature));
        assert_eq!(open(&other, &s.envelope, &s.epoch_key), Err(Error::Sealed));
        assert_eq!(open(&s.core, &s.envelope, &[9; 32]), Err(Error::Sealed));
        let mut moved = s.envelope.clone();
        moved.epoch += 1;
        assert_eq!(moved.check(&s.core, &by), Err(Error::Signature));
        assert_eq!(open(&s.core, &moved, &s.epoch_key), Err(Error::Sealed));
        // Sealed for a core the entry is not of.
        let sealed = seal(&other, &s.entry, 0, &s.epoch_key, [5; 32], &s.sealer);
        assert_eq!(sealed, Err(Error::Core));
    }
}

/// Every kind, sealed by somebody who is not its writer, and read back from one
/// body as a server sends it.
#[test]
fn every_entry_is_sealed_and_opened_again() {
    let (made, passes_on) = (made(), SigningKey::from_seed(&[4; 32]).unwrap());
    let core = made[0].0;
    let mut body = Vec::new();
    for (i, (_, entry)) in made.iter().enumerate() {
        let salt = [i as u8; 32];
        let envelope = seal(&core, entry, 7, &[6; 32], salt, &passes_on).unwrap();
        let added = envelope.to_bytes().len() - size(entry);
        let kind = Header::from_bytes(&entry.header).unwrap().kind;
        let apart = Kind::may_lose_words(kind);
        assert_eq!(added, if apart { 197 } else { 136 }, "entry {i}");
        assert!(added <= 200);
        body.extend(envelope.to_bytes());
    }
    let mut rest = body.as_slice();
    for (id, entry) in &made {
        let (envelope, after) = Envelope::read(rest).unwrap();
        assert_eq!((envelope.id, envelope.epoch), (*id, 7));
        let by = *passes_on.verifying_key().as_bytes();
        assert!(envelope.check(&core, &by).is_ok());
        assert_eq!(open(&core, &envelope, &[6; 32]).as_ref(), Ok(entry));
        rest = after;
    }
    assert!(rest.is_empty());
}

#[test]
fn an_entry_without_its_words_is_sealed_without_them() {
    let made = made();
    let key = SigningKey::from_seed(&[1; 32]).unwrap();
    let without = |n: usize| {
        let mut entry = made[n].1.clone();
        entry.body = None;
        entry
    };
    let note = without(2);
    let envelope = seal(&made[0].0, &note, 0, &[4; 32], [5; 32], &key).unwrap();
    assert_eq!((envelope.payload_len, envelope.key_len()), (0, Ok(0)));
    assert_eq!(envelope.to_bytes().len() - size(&note), 136);
    assert_eq!(open(&made[0].0, &envelope, &[4; 32]), Ok(note));
    let sealed = seal(&made[0].0, &without(11), 0, &[4; 32], [5; 32], &key);
    assert_eq!(sealed, Err(Error::Missing));
}

#[test]
fn the_proofs_for_a_server_hold_for_what_they_name() {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let made = made();
    let (core, genesis) = (made[0].0, &made[0].1.header);
    let ana = SigningKey::from_seed(&bytes(&record["keys"]["ana"], "seed")).unwrap();
    let public = *ana.verifying_key().as_bytes();

    let v = &record["share"];
    let (name, address) = (text(v, "name"), text(v, "address"));
    let token: [u8; 32] = bytes(v, "token_hash");
    let proof = prove_share(&ana, &core, name, address, &token);
    assert_eq!(hex(&proof), text(v, "signature"));
    let check = |name, address, token| check_share(genesis, &proof, name, address, token);
    assert_eq!(check(name, address, &token), Ok((core, public)));
    for changed in [
        check("acme/frontend", address, &token),
        check(name, "https://other.example", &token),
        check(name, address, &[0; 32]),
        check("acme/backen", "dhttps://crag.example", &token),
        check_share(genesis, &proof[..63], name, address, &token),
    ] {
        assert_eq!(changed, Err(Error::Signature));
    }
    // The header of any other entry names no core, whoever signs for it.
    let other = &made[1].1.header;
    let proof = prove_share(&ana, &made[1].0, name, address, &token);
    let err = Error::Form("its header does not start a core");
    assert_eq!(check_share(other, &proof, name, address, &token), Err(err));

    let v = &record["register"];
    let token: [u8; 32] = bytes(v, "token_hash");
    let address = text(v, "address");
    let proof = prove_key(&ana, &core, address, &token);
    assert_eq!(hex(&proof), text(v, "signature"));
    let check = |key, core, address, token| check_key(key, &proof, core, address, token);
    assert_eq!(check(&public, &core, address, &token), Ok(()));
    for changed in [
        check(&[9; 32], &core, address, &token),
        check(&public, &made[1].0, address, &token),
        check(&public, &core, "https://other.example", &token),
        check(&public, &core, address, &[0; 32]),
    ] {
        assert_eq!(changed, Err(Error::Signature));
    }
}

/// A public log keeps this of an entry.
#[test]
fn a_leaf_is_over_an_entrys_id_and_signature() {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let (id, entry) = &made()[number(&record["leaf"], "entry") as usize];
    assert_eq!(
        hex(&leaf(id, &entry.signature)),
        text(&record["leaf"], "hash")
    );
}

/// A server that holds an entry sealed has its id and its signature, and knows
/// the keys it can be from.
#[test]
fn whose_signature_an_entry_has_shows_without_the_entry() {
    let made = made();
    let (id, entry) = &made[1];
    let writer = Header::from_bytes(&entry.header).unwrap().writer;
    let other = *SigningKey::from_seed(&[9; 32])
        .unwrap()
        .verifying_key()
        .as_bytes();
    assert!(signed_by(id, &entry.signature, &writer));
    assert!(!signed_by(id, &entry.signature, &other));
    assert!(!signed_by(&made[0].0, &entry.signature, &writer));
    assert!(!signed_by(id, &entry.signature, &[0; 32]), "not a key");
}

#[test]
fn an_epoch_key_opens_for_the_member_it_was_wrapped_for() {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let v = &record["epoch_key"];
    let core = made()[0].0;
    let (member, key): ([u8; 32], [u8; 32]) = (bytes(v, "member"), bytes(v, "key"));
    let (label, epoch) = (text(v, "label"), number(v, "epoch") as u32);
    let fixed = unhex(text(v, "wrapped")).unwrap();
    assert_eq!(fixed[..12], bytes::<12>(v, "nonce"));

    let drawn = wrap_epoch(&member, &core, label, epoch, &key).unwrap();
    for wrapped in [&fixed, &drawn] {
        assert_eq!(wrapped.len(), 60);
        let open = |member: &[u8; 32], core: &Id, label, epoch, wrapped: &[u8]| {
            open_epoch(member, core, label, epoch, wrapped).map(|key| key.expose().to_vec())
        };
        let opened = open(&member, &core, label, epoch, wrapped);
        assert_eq!(opened, Ok(key.to_vec()));
        for changed in [
            open(&[9; 32], &core, label, epoch, wrapped),
            open(&member, &Id([1; 32]), label, epoch, wrapped),
            open(&member, &core, "cleo", epoch, wrapped),
            open(&member, &core, label, epoch + 1, wrapped),
            open(&member, &core, label, epoch, &wrapped[..59]),
            open(&member, &core, label, epoch, &[]),
        ] {
            assert_eq!(changed, Err(Error::Sealed));
        }
    }
}
