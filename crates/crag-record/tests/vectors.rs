//! The format against fixed vectors, through the public API.
//!
//! The files in `vectors/` were made by a separate implementation in Python,
//! before this one. `record.json` and `sample.jsonl` are one whole core, and
//! `refused.json` holds exports with one thing wrong in each.

use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{hex, unhex};
use crag_crypto::{sha256, Message};
use crag_record::{
    json, line, sign, Body, Draft, Entry, Error, Genesis, Id, Kind, Late, LetIn, Link, Note,
    Payload, Place, Rel, Role,
};
use serde_json::Value;

const RECORD: &str = include_str!("vectors/record.json");
const SAMPLE: &[u8] = include_bytes!("vectors/sample.jsonl");
const REFUSED: &str = include_str!("vectors/refused.json");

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
        other => panic!("{other}"),
    }
}

/// Signs every entry of `record.json` from what it is made of, and compares
/// each with what the other implementation made.
fn made() -> Vec<(Id, Entry)> {
    let record: Value = serde_json::from_str(RECORD).unwrap();
    let mut made: Vec<(Id, Entry)> = Vec::new();
    for (i, e) in list(&record["entries"]).iter().enumerate() {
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

/// Reads a whole export: the core, and each entry with its place. `Err` has
/// the number of the line that is refused and why.
fn read(file: &[u8]) -> Result<Vec<(Place, Entry)>, (usize, String)> {
    let mut lines = file.strip_suffix(b"\n").unwrap().split(|b| *b == b'\n');
    let head = std::str::from_utf8(lines.next().unwrap()).unwrap();
    let core = line::read_head(head).unwrap();
    let mut entries: Vec<(Place, Entry)> = Vec::new();
    for (number, line) in (2..).zip(lines) {
        let checked = line::read(line).and_then(|e| Ok((e.check(&core)?, e)));
        let ((id, header), entry) = checked.map_err(|e| (number, program_says(&e).to_string()))?;
        let height = header.height;
        let place = Place { height, id };
        if entries.last().is_some_and(|(last, _)| *last >= place) {
            return Err((number, "the lines are not in order".into()));
        }
        entries.push((place, entry));
    }
    Ok(entries)
}

/// What the program that checks a core without crag says where crag-record
/// gives this error.
fn program_says(e: &Error) -> &'static str {
    match e {
        Error::Form("its line has another form") => "not an entry",
        Error::Form("its line is not UTF-8") => "the line is not canonical",
        Error::Form("its words are not canonical JSON") => "the line is not canonical",
        Error::Crypto(crag_crypto::Error::Encoding(_)) => "the line is not canonical",
        Error::Form("its header is malformed") => "not a version 2 header",
        Error::Form("its time is out of range") => "its time is out of range",
        Error::Crypto(crag_crypto::Error::Key(_)) => "the signature does not verify",
        Error::Signature => "the signature does not verify",
        Error::Core => "an entry of another core",
        Error::Missing => "its words are missing",
        Error::TooLong(..) => "its words are too long",
        Error::Form("its blinder is not 32 bytes") => "the words are not the ones signed",
        Error::Words => "the words are not the ones signed",
        other => panic!("{other:?} has no text in the program"),
    }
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
fn a_bad_export_is_refused_at_its_line_for_its_reason() {
    let refused: Value = serde_json::from_str(REFUSED).unwrap();
    let cases = list(&refused["cases"]);
    for case in cases {
        let mut file = text(case, "file").as_bytes().to_vec();
        if let Some(at) = case["at"].as_array() {
            let byte = unhex(at[0].as_str().unwrap()).unwrap();
            let stands_for = byte.repeat(at[1].as_u64().unwrap() as usize);
            let place = file.iter().position(|b| *b == b'@').unwrap();
            file.splice(place..=place, stands_for);
        }
        let line = number(case, "line") as usize;
        let why = text(case, "why").to_string();
        let got = read(&file).map(|entries| entries.len());
        assert_eq!(got, Err((line, why)), "{}", text(case, "case"));
    }
    assert_eq!(cases.len(), 39);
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
    assert_eq!(whole(Payload::Deletion, 1), 278);
    let identity = vec![link("person", "ana"), link("machine", "laptop")];
    assert_eq!(whole(Payload::Identity(identity), 0), 293);
    let added = LetIn::Added {
        key: [1; 32],
        role: Role::Writer,
        label: "ben".into(),
    };
    assert_eq!(whole(Payload::Writer(added), 0), 362);
    let continues = LetIn::Continues { key: [1; 32] };
    assert_eq!(whole(Payload::Writer(continues), 0), 336);
    let genesis = Genesis {
        name: "acme/backend".into(),
        label: "laptop".into(),
    };
    assert_eq!(whole(Payload::Genesis(genesis), 0), 148 + 96 + 40);
}
