//! Whole cores: which entries count, and which notes answer a subject.
//!
//! Every test makes a core, says what should come of it, and gives the same
//! export to `verify_core.py`, which was written from the format alone. Where
//! Python or its `cryptography` package is missing, that half is skipped.

mod common;

use common::{read, read_alone, refused, SAMPLE};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::hex;
use crag_crypto::{sha256, Domain};
use crag_record::{
    cuts, heads, id_of, json, judge, line, replaced, stands_over, Body, Chains, Cuts, Entry,
    Header, Id, Judged, Kind, Leaving, LetIn, Link, Linked, Links, Note, Out, Payload, Place, Rel,
    Removal, Removed, Role, State,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::convert::Infallible;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use State::{AfterRemoval, NotPermitted, NotUnderstood, Unadmitted, Waits};

// --- Making a core

/// The writers, by the seed of their key. Ana makes every core.
const ANA: u8 = 1;
const BEN: u8 = 2;
const CLEO: u8 = 3;
const DAN: u8 = 4;
const EVE: u8 = 5;

fn key(of: u8) -> SigningKey {
    SigningKey::from_seed(&[of; 32]).unwrap()
}

fn public(of: u8) -> [u8; 32] {
    *key(of).verifying_key().as_bytes()
}

/// A core as one copy of it holds it.
struct Core {
    id: Id,
    entries: Vec<(Id, Entry)>,
    /// For each key, the `prev` and the `seq` of the next entry it signs.
    next: HashMap<u8, (Id, u32)>,
}

impl Core {
    fn new() -> Core {
        Core::starting(|_| ())
    }

    /// A core whose first header is changed before it is signed.
    fn starting(change: impl FnOnce(&mut Header)) -> Core {
        let mut core = Core {
            id: Id::NONE,
            entries: Vec::new(),
            next: HashMap::from([(ANA, (Id::NONE, 0))]),
        };
        let words = r#"{"label":"ana","name":"acme/backend"}"#;
        core.id = core.raw(ANA, 0, words, &[], |h| {
            h.height = 0;
            change(h);
        });
        core.next.insert(ANA, (core.id, 1));
        core
    }

    /// Signs an entry and leaves its writer's chain where it was. `change` may
    /// make anything of the header, and nothing here looks at it.
    fn raw(
        &mut self,
        by: u8,
        kind: u8,
        words: &str,
        parents: &[Id],
        change: impl FnOnce(&mut Header),
    ) -> Id {
        const PAYLOAD: Domain = Domain::new("crag-record/payload/v2");
        const SIGNATURE: Domain = Domain::new("crag-record/signature/v2");
        let (prev, seq) = self.next.get(&by).copied().unwrap_or((self.id, 0));
        let below = parents
            .iter()
            .chain([&prev])
            .filter_map(|id| self.header(id));
        let body = Body {
            blinder: [7; 32],
            payload: words.into(),
        };
        let mut header = Header {
            kind,
            core: self.id,
            writer: public(by),
            seq,
            height: below.map(|h| h.height).max().unwrap_or(0).wrapping_add(1),
            created_at: self.entries.len() as u64,
            prev,
            commitment: sha256(PAYLOAD.over(&[&body.blinder, &body.payload])),
            behind: 0,
            parents: parents.to_vec(),
        };
        change(&mut header);
        let header = header.to_bytes();
        let id = id_of(&header);
        let signature = key(by).sign(SIGNATURE.over(&[&id.0]));
        let body = Some(body);
        self.entries.push((
            id,
            Entry {
                header,
                signature,
                body,
            },
        ));
        id
    }

    /// The next entry of a writer.
    fn put(
        &mut self,
        by: u8,
        kind: Kind,
        words: &str,
        parents: &[Id],
        change: impl FnOnce(&mut Header),
    ) -> Id {
        let id = self.raw(by, kind as u8, words, parents, change);
        self.follow(by, id);
        id
    }

    /// The writer's next entry comes after this one.
    fn follow(&mut self, by: u8, id: Id) {
        let seq = self.header(&id).unwrap().seq.wrapping_add(1);
        self.next.insert(by, (id, seq));
    }

    fn header(&self, id: &Id) -> Option<Header> {
        let (_, entry) = self.entries.iter().find(|(at, _)| at == id)?;
        Some(Header::from_bytes(&entry.header).unwrap())
    }

    fn links(&self, id: Id) -> Result<Links<Id>, Infallible> {
        Ok(links(&self.header(&id).unwrap()))
    }

    /// A note on the subject `s`.
    fn note(&mut self, by: u8, over: &[Id]) -> Id {
        self.note_on(by, "s", &[], over)
    }

    fn note_on(&mut self, by: u8, subject: &str, refs: &[(Rel, Id)], over: &[Id]) -> Id {
        let parents = ascending(over);
        let at = |id: &Id| parents.iter().position(|p| p == id).unwrap() as u8;
        let words = words(&Payload::Note(Note {
            story: "a note".into(),
            note_type: "decision".into(),
            subject: Some(subject.into()),
            refs: refs.iter().map(|(rel, to)| (*rel, at(to))).collect(),
            ..Note::default()
        }));
        self.put(by, Kind::Note, &words, &parents, |_| ())
    }

    /// A note on `s` put behind `above`, and over the others.
    fn late(&mut self, by: u8, above: Id, over: &[Id]) -> Id {
        let parents = ascending(&[&[above], over].concat());
        let behind = 1 + parents.iter().position(|p| *p == above).unwrap() as u8;
        self.put(by, Kind::Note, NOTE, &parents, |h| h.behind = behind)
    }

    fn relate(&mut self, by: u8, note: Id, rel: Rel, to: Id) -> Id {
        let words = words(&Payload::Relation(rel));
        self.put(by, Kind::Relation, &words, &[note, to], |_| ())
    }

    /// Says something else about the two notes that `was` is about.
    fn correct(&mut self, by: u8, was: Id, rel: Rel) -> Id {
        let words = words(&Payload::Relation(rel));
        let about = self.header(&was).unwrap().parents;
        let parents = [about[0], about[1], was];
        self.put(by, Kind::Relation, &words, &parents, |_| ())
    }

    fn delete(&mut self, by: u8, id: Id) -> Id {
        self.put(by, Kind::Deletion, "{}", &[id], |_| ())
    }

    fn let_in(&mut self, by: u8, new: u8, role: Role) -> Id {
        let words = words(&Payload::Writer(LetIn::Added {
            key: public(new),
            role,
            label: "a writer".into(),
        }));
        let id = self.put(by, Kind::Writer, &words, &[], |_| ());
        self.next.insert(new, (id, 0));
        id
    }

    fn hand_over(&mut self, by: u8, new: u8) -> Id {
        let key = public(new);
        let words = words(&Payload::Writer(LetIn::Continues { key }));
        let id = self.put(by, Kind::Writer, &words, &[], |_| ());
        self.next.insert(new, (id, 0));
        id
    }

    /// Ends the seat `made` by that entry, after its `last` ones.
    fn remove(&mut self, by: u8, made: Id, last: &[Id]) -> Id {
        let (seat, epoch) = (made, 1);
        let words = words(&Payload::WriterRemoved(Removed { seat, epoch }));
        self.put(by, Kind::WriterRemoved, &words, &ascending(last), |_| ())
    }

    /// Says who it is, with these links.
    fn says(&mut self, by: u8, links: &[(&str, String)]) -> Id {
        let link = |(kind, name): &(&str, String)| Link {
            kind: (*kind).into(),
            name: name.clone(),
            vouched: None,
        };
        let words = words(&Payload::Identity(links.iter().map(link).collect()));
        self.put(by, Kind::Identity, &words, &[], |_| ())
    }

    /// Says that the computer of this key is the same person's.
    fn names(&mut self, by: u8, other: u8) -> Id {
        self.says(
            by,
            &[("device", format!("ed25519:{}", hex(&public(other))))],
        )
    }

    /// Says that the computer that made the core is out, after its `last` entry.
    fn leave_out(&mut self, by: u8, last: Id) -> Id {
        let (key, until) = (public(ANA), 4);
        self.says(by, &[("out", Out { key, until, last }.text())])
    }

    /// The same core in a copy that never got these entries.
    fn without(&self, missing: &[Id]) -> Core {
        let here = self.entries.iter().filter(|(id, _)| !missing.contains(id));
        Core {
            id: self.id,
            entries: here.cloned().collect(),
            next: self.next.clone(),
        }
    }

    fn erase(&mut self, id: Id) {
        let entry = self.entries.iter_mut().find(|(at, _)| *at == id);
        entry.unwrap().1.body = None;
    }

    fn export(&self) -> Vec<u8> {
        let mut entries: Vec<(Place, &Entry)> = Vec::new();
        for (id, entry) in &self.entries {
            let height = Header::from_bytes(&entry.header).unwrap().height;
            entries.push((Place { height, id: *id }, entry));
        }
        entries.sort_by_key(|(place, _)| *place);
        let mut file = line::write_head(&self.id).into_bytes();
        for (_, entry) in entries {
            file.push(b'\n');
            file.extend(line::write(entry));
        }
        file.push(b'\n');
        file
    }

    /// Asserts that these entries do not count and every other one does, that
    /// these are the heads of `s`, and that the program says the same.
    fn expect(&self, uncounted: &[(Id, State)], heads: &[Id]) {
        let file = self.export();
        let reading = Reading::of(&file);
        let states = reading.uncounted();
        let sorted = |mut all: Vec<(Id, State)>| {
            all.sort_by_key(|(id, _)| *id);
            all
        };
        assert_eq!(sorted(states), sorted(uncounted.to_vec()));
        let subjects = reading.subjects();
        let found = subjects.iter().find(|((_, subject), _)| subject == "s");
        let found = found.map_or(&[][..], |(_, heads)| heads);
        assert_eq!(ascending(found), ascending(heads), "the heads");
        assert_agrees(&[file]);
    }
}

const NOTE: &str = r#"{"story":"a note","subject":"s","type":"decision"}"#;
const ASK: &str = r#"{"ask":"first","how":"said"}"#;
const ASK_NO_MORE: &str = r#"{"ask":"none","how":"typed"}"#;

fn words(payload: &Payload) -> String {
    String::from_utf8(json::encode(&payload.to_object()).unwrap()).unwrap()
}

fn links(header: &Header) -> Links<Id> {
    let (over, behind) = header.split();
    let height = header.height;
    Links {
        height,
        over,
        behind,
    }
}

fn ascending(ids: &[Id]) -> Vec<Id> {
    let mut ids = ids.to_vec();
    ids.sort();
    ids.dedup();
    ids
}

// --- Reading one

struct Held {
    place: Place,
    header: Header,
    /// `None` when they are gone or not understood.
    says: Option<Payload>,
    judged: Judged,
}

/// What a copy makes of the entries it holds, each asked about once the ones it
/// links to are known.
struct Reading {
    core: Id,
    held: HashMap<Id, Held>,
}

impl Reading {
    fn of(file: &[u8]) -> Reading {
        let mut left = read(file).unwrap();
        let head = file.split(|b| *b == b'\n').next().unwrap();
        let mut reading = Reading {
            core: line::read_head(std::str::from_utf8(head).unwrap()).unwrap(),
            held: HashMap::new(),
        };
        let here: HashSet<Id> = left.iter().map(|(place, _)| place.id).collect();
        while !left.is_empty() {
            let before = left.len();
            left.retain(|(place, entry)| {
                let h = Header::from_bytes(&entry.header).unwrap();
                let known = |id: &Id| reading.held.contains_key(id) || !here.contains(id);
                let genesis = h.known() == Some(Kind::Genesis);
                if !genesis && !h.parents.iter().chain([&h.prev]).all(known) {
                    return true;
                }
                let payload = entry.body.as_ref().map(|b| b.payload.as_slice());
                let parents: Vec<_> = h.parents.iter().map(|p| reading.linked(p)).collect();
                let stands =
                    |upper: &Id, lower: &Id| stands_over(*upper, *lower, |n| reading.links(n));
                let prev = reading.linked(&h.prev);
                let judged = judge(&place.id, &h, payload, prev.as_ref(), &parents, stands);
                let Ok(judged) = judged;
                let says = payload.zip(h.known()).and_then(|(payload, kind)| {
                    let object = json::decode(payload).unwrap();
                    Payload::read(kind, &object, h.parents.len()).ok()
                });
                let held = Held {
                    place: *place,
                    header: h,
                    says,
                    judged,
                };
                reading.held.insert(place.id, held);
                false
            });
            assert!(left.len() < before);
        }
        let cuts = reading.cuts();
        let gone: Vec<Id> = {
            let mut chains = &reading;
            let counted = reading
                .held
                .keys()
                .filter(|id| reading.state(id) == State::Counts);
            counted
                .filter(|id| !unwrap(cuts.keeps(id, &mut chains)))
                .copied()
                .collect()
        };
        for id in gone {
            reading.held.get_mut(&id).unwrap().judged.state = AfterRemoval;
        }
        reading
    }

    fn state(&self, id: &Id) -> State {
        self.held[id].judged.state
    }

    fn linked(&self, id: &Id) -> Option<Linked> {
        let held = self.held.get(id)?;
        Some(Linked {
            id: *id,
            header: held.header.clone(),
            state: held.judged.state,
            seat: held.judged.seat,
            let_in: match &held.says {
                Some(Payload::Writer(let_in)) => Some(let_in.clone()),
                _ => None,
            },
            stays: !(self.said(held, "out").is_empty() && self.said(held, "device").is_empty()),
        })
    }

    fn links(&self, id: Id) -> Result<Links<Id>, Infallible> {
        Ok(links(&self.held[&id].header))
    }

    /// The links of this kind that an identity has and nobody vouches for.
    fn said(&self, held: &Held, kind: &str) -> Vec<String> {
        let passed = matches!(held.judged.state, State::Counts | AfterRemoval);
        match &held.says {
            Some(Payload::Identity(links)) if passed => {
                let own = links.iter().filter(|link| link.vouched.is_none());
                let own = own.filter(|link| link.kind == kind);
                own.map(|link| link.name.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The first `out` of each owner whom the creator's seat named.
    fn outs(&self) -> Vec<Leaving> {
        let Some(first) = self.held.get(&self.core) else {
            return Vec::new();
        };
        let all = self.in_order();
        let text = |key: &[u8; 32]| format!("ed25519:{}", hex(key));
        let mut holds = HashMap::from([(text(&first.header.writer), self.core)]);
        for held in &all {
            if held.judged.state != State::Counts {
                continue;
            }
            let (key, seat) = match &held.says {
                Some(Payload::Writer(LetIn::Added { key, .. })) => (key, held.place.id),
                Some(Payload::Writer(LetIn::Continues { key })) => {
                    (key, held.judged.seat.unwrap().rank.id)
                }
                _ => continue,
            };
            holds.entry(text(key)).or_insert(seat);
        }
        let seat_of = |held: &Held| held.judged.seat;
        let of_maker = |held: &&&Held| seat_of(held).is_some_and(|seat| seat.rank.id == self.core);
        let named = all.iter().filter(of_maker);
        let named = named.flat_map(|held| self.said(held, "device"));
        let named: HashSet<Id> = named.filter_map(|key| holds.get(&key).copied()).collect();
        let mut outs: Vec<Leaving> = Vec::new();
        for held in &all {
            for said in self.said(held, "out") {
                let (seat, out) = (seat_of(held).unwrap(), Out::read(&said));
                let Some(out) = out.filter(|out| out.key == first.header.writer) else {
                    continue;
                };
                let last = self.held.get(&out.last).and_then(seat_of);
                let is_first = !outs.iter().any(|out| out.rank == seat.rank);
                if seat.role == Role::Owner
                    && seat.rank.id != self.core
                    && named.contains(&seat.rank.id)
                    && last.is_some_and(|last| last.rank.id == self.core)
                    && is_first
                {
                    outs.push(Leaving {
                        place: held.place,
                        rank: seat.rank,
                        last: out.last,
                    });
                }
            }
        }
        outs
    }

    fn cuts(&self) -> Cuts {
        let mut removals = Vec::new();
        for held in self.held.values() {
            if let (State::Counts, Some(Payload::WriterRemoved(removed))) =
                (held.judged.state, &held.says)
            {
                removals.push(Removal {
                    place: held.place,
                    rank: held.judged.seat.unwrap().rank,
                    seat: removed.seat,
                });
            }
        }
        unwrap(cuts(&self.core, self.outs(), removals, &mut &*self))
    }

    /// In the order of the file.
    fn in_order(&self) -> Vec<&Held> {
        let mut all: Vec<&Held> = self.held.values().collect();
        all.sort_by_key(|held| held.place);
        all
    }

    fn uncounted(&self) -> Vec<(Id, State)> {
        let all = self.in_order().into_iter();
        let states = all.map(|held| (held.place.id, held.judged.state));
        states
            .filter(|(_, state)| *state != State::Counts)
            .collect()
    }

    /// The entries that count, of these kinds.
    fn counted(&self, kinds: &[Kind]) -> Vec<&Held> {
        let mut all = self.in_order();
        all.retain(|held| {
            held.judged.state == State::Counts && kinds.contains(&held.header.known().unwrap())
        });
        all
    }

    fn deleted(&self) -> HashSet<Id> {
        let deletions = self.counted(&[Kind::Deletion]);
        deletions
            .iter()
            .map(|held| held.header.parents[0])
            .collect()
    }

    /// Each project and subject with its heads, in the order of their places.
    fn subjects(&self) -> BTreeMap<(String, String), Vec<Id>> {
        let deleted = self.deleted();
        let notes = self.counted(&[Kind::Note]);
        let notes = notes.into_iter().filter(|n| !deleted.contains(&n.place.id));

        // What each note says of each other, the last statement of the two.
        let mut said: HashMap<(Id, Id), Rel> = HashMap::new();
        for held in self.counted(&[Kind::Note, Kind::Relation]) {
            let parents = &held.header.parents;
            match held.says.as_ref() {
                Some(Payload::Relation(rel)) => {
                    said.insert((parents[0], parents[1]), *rel);
                }
                Some(Payload::Note(note)) => {
                    let refs = note.refs.iter();
                    said.extend(refs.map(|(rel, i)| ((held.place.id, parents[*i as usize]), *rel)));
                }
                _ => {}
            }
        }
        let standing: HashSet<Id> = notes.clone().map(|held| held.place.id).collect();
        let by = |lower: Id| {
            let replaces = said.iter().filter(|((upper, to), rel)| {
                **rel == Rel::Replaces && *to == lower && standing.contains(upper)
            });
            Ok::<_, Infallible>(replaces.map(|((upper, _), _)| *upper).collect())
        };

        let mut live: BTreeMap<(String, String), Vec<Id>> = BTreeMap::new();
        for held in notes {
            let id = held.place.id;
            if let Some(Payload::Note(note)) = &held.says {
                if let Some(subject) = note.subject.clone().filter(|_| !unwrap(replaced(id, by))) {
                    let project = note.project.clone().unwrap_or_default();
                    live.entry((project, subject)).or_default().push(id);
                }
            }
        }
        for notes in live.values_mut() {
            *notes = unwrap(heads(notes, |n| self.links(n)));
        }
        live
    }

    /// Each key that signed two entries with one number, and the lowest such.
    fn forks(&self) -> BTreeMap<[u8; 32], u32> {
        let mut times: BTreeMap<([u8; 32], u32), usize> = BTreeMap::new();
        for held in self.held.values() {
            let at = (held.header.writer, held.header.seq);
            *times.entry(at).or_default() += 1;
        }
        let twice = times.into_iter().rev().filter(|(_, times)| *times > 1);
        twice.map(|((key, seq), _)| (key, seq)).collect()
    }

    /// What the program prints for the same file, with states for its reasons.
    fn report(&self) -> String {
        const KINDS: [&str; 8] = [
            "genesis",
            "writer",
            "writer_removed",
            "note",
            "relation",
            "deletion",
            "identity",
            "ask",
        ];
        let uncounted = self.uncounted();
        let mut out = format!(
            "{} entries verify. Not counted: {}. Deleted: {}.\n",
            self.held.len(),
            uncounted.len(),
            self.deleted().len()
        );
        for (id, state) in uncounted {
            let kind = usize::from(self.held[&id].header.kind);
            let kind = KINDS.get(kind).unwrap_or(&"unknown");
            out += &format!("  {} ({kind}) does not count: {state:?}\n", id.short());
        }
        for (key, seq) in self.forks() {
            let key = hex(&key[..4]);
            out += &format!("  {key} signed two entries numbered {seq}\n");
        }
        for ((_, subject), heads) in self.subjects() {
            let verb = ["stands at", "open between"][usize::from(heads.len() > 1)];
            let heads: Vec<String> = heads.iter().map(Id::short).collect();
            out += &format!("  {subject}: {verb} {}\n", heads.join(", "));
        }
        out
    }
}

impl Chains for &Reading {
    type Error = Infallible;

    fn seat(&mut self, id: &Id) -> Result<Id, Infallible> {
        Ok(self.held[id].judged.seat.unwrap().rank.id)
    }

    fn last(&mut self, removal: &Id) -> Result<Vec<Id>, Infallible> {
        Ok(self.held[removal].header.parents.clone())
    }

    fn leads(&mut self, last: &Id, id: &Id) -> Result<bool, Infallible> {
        let seat = self.seat(last)?;
        let mut at = *last;
        while at != *id {
            at = self.held[&at].header.prev;
            if !self.held.contains_key(&at) || self.seat(&at)? != seat {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn unwrap<T>(result: Result<T, Infallible>) -> T {
    let Ok(value) = result;
    value
}

// --- The program that checks a core without crag

/// What the program says of each file, or `None` where it cannot run.
#[expect(clippy::disallowed_methods, reason = "this crate has no `start`")]
fn program(files: &[Vec<u8>]) -> Option<Vec<String>> {
    static PYTHON: OnceLock<Option<&str>> = OnceLock::new();
    let python = PYTHON.get_or_init(|| {
        let works = |name: &&str| {
            let run = Command::new(name)
                .args(["-c", "import cryptography"])
                .output();
            run.is_ok_and(|out| out.status.success())
        };
        let found = ["python3", "python"].into_iter().find(works);
        if found.is_none() {
            eprintln!("skipped: verify_core.py needs Python and its cryptography package");
        }
        found
    });

    // One process for all of them: most of its time goes in starting.
    const EACH: &str = "import sys
sys.path.insert(0, sys.argv[1])
import verify_core
for path in sys.argv[2:]:
    try: verify_core.verify(path)
    except SystemExit as why: print(why)
    print('--')";
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let run = format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(run);
    let python = (*python)?;
    std::fs::create_dir_all(&folder).unwrap();
    let mut command = Command::new(python);
    command.args(["-B", "-X", "utf8", "-c", EACH]);
    command.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"));
    for (i, file) in files.iter().enumerate() {
        let path = folder.join(format!("{i}.jsonl"));
        std::fs::write(&path, file).unwrap();
        command.arg(path);
    }
    let out = command.output().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8(out.stdout).unwrap().replace('\r', "");
    let said: Vec<String> = said.split_terminator("--\n").map(String::from).collect();
    assert_eq!(said.len(), files.len());
    Some(said)
}

/// The state each reason of the program stands for.
fn state_for(why: &str) -> State {
    match why {
        "waits for an entry this file does not have" => Waits,
        "not a first entry"
        | "links to an entry whose key was not let in"
        | "wrong height"
        | "not a place behind another note"
        | "nobody let this key in"
        | "not its writer's next entry"
        | "its key had been handed over" => Unadmitted,
        "its writer had been removed" => AfterRemoval,
        "may not let a key in"
        | "may not remove this seat"
        | "may not erase whose a computer is" => NotPermitted,
        "a kind this program does not know"
        | "its links are not in the known form"
        | "its words are not in the known form"
        | "a removal that links to another seat" => NotUnderstood,
        other => panic!("{other}"),
    }
}

/// Asserts that the program says of each file what crag-record says.
fn assert_agrees(files: &[Vec<u8>]) {
    for (file, said) in files.iter().zip(program(files).unwrap_or_default()) {
        assert_eq!(Reading::of(file).report(), with_states(&said));
    }
}

/// What the program printed, with states in place of its reasons.
fn with_states(said: &str) -> String {
    const WHY: &str = "does not count: ";
    let said = said.lines().map(|line| match line.split_once(WHY) {
        Some((entry, why)) => format!("{entry}{WHY}{:?}\n", state_for(why)),
        None => format!("{line}\n"),
    });
    said.collect()
}

// --- The fixed vectors

#[test]
fn the_sample_core_is_read_as_the_program_reads_it() {
    let reading = Reading::of(SAMPLE);
    let after: Vec<String> = reading
        .uncounted()
        .iter()
        .map(|(id, _)| id.short())
        .collect();
    assert_eq!(after, ["7c10fa61", "64859f7c"]);
    let report = reading.report();
    assert!(report.starts_with("17 entries verify. Not counted: 2. Deleted: 1.\n"));
    assert!(report
        .ends_with("  ed4928c6 signed two entries numbered 0\n  deploy.key: stands at d72745a5\n"));
    assert_eq!(report.matches("AfterRemoval").count(), 2);

    // Before the note that settles the subject.
    let lines: Vec<&[u8]> = SAMPLE.split_inclusive(|b| *b == b'\n').collect();
    let settled = lines[1..].iter().filter(|l| !said_later(l)).copied();
    let early = [&[lines[0]], settled.collect::<Vec<_>>().as_slice()]
        .concat()
        .concat();
    assert_eq!(
        Reading::of(&early).report(),
        "9 entries verify. Not counted: 0. Deleted: 0.\n  \
         deploy.key: open between 6c27c633, e1b55104\n"
    );
    assert_agrees(&[SAMPLE.to_vec(), early]);
}

/// The points on which the format page can be misread.
#[test]
fn the_cores_of_read_json_are_read_as_it_says() {
    let read: serde_json::Value = serde_json::from_str(include_str!("vectors/read.json")).unwrap();
    let cases = read["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 6);
    for case in cases {
        let lines = case["says"].as_array().unwrap().iter();
        let says: String = lines
            .map(|line| format!("{}\n", line.as_str().unwrap()))
            .collect();
        let file = case["file"].as_str().unwrap().as_bytes().to_vec();
        let report = Reading::of(&file).report();
        assert_eq!(report, with_states(&says), "{}", case["case"]);
        if let Some(said) = program(&[file]) {
            assert_eq!(said, [says], "{}", case["case"]);
        }
    }
}

/// Asks to be asked first, made apart from this crate like the other vectors.
#[test]
fn the_asks_of_asks_json_are_read_as_it_says() {
    let asks: serde_json::Value = serde_json::from_str(include_str!("vectors/asks.json")).unwrap();
    let lines = asks["says"].as_array().unwrap().iter();
    let says: String = lines
        .map(|line| format!("{}\n", line.as_str().unwrap()))
        .collect();
    let file = asks["file"].as_str().unwrap().as_bytes().to_vec();
    assert_eq!(Reading::of(&file).report(), with_states(&says));
    if let Some(said) = program(&[file]) {
        assert_eq!(said, [says]);
    }
}

#[test]
fn the_readme_says_what_the_program_prints() {
    let Some(said) = program(&[SAMPLE.to_vec()]) else {
        return;
    };
    let readme = include_str!("../README.md");
    assert!(readme.contains(&said[0]), "{}", said[0]);
}

/// Whether the entry on this line of the sample is one of those after the first
/// nine.
fn said_later(line: &[u8]) -> bool {
    let entry = line::read(line.strip_suffix(b"\n").unwrap()).unwrap();
    let at = Header::from_bytes(&entry.header).unwrap().created_at;
    at > 1766400005000000
}

#[test]
fn the_program_refuses_the_same_files_for_the_same_reasons() {
    let cases = refused();
    let files: Vec<Vec<u8>> = cases.iter().map(|case| case.file.clone()).collect();
    let Some(said) = program(&files) else { return };
    for (case, said) in cases.iter().zip(said) {
        let (line, why) = &case.why;
        let expected = format!("line {line}: {why}. Nothing was read.\n");
        assert_eq!(said, expected, "{}", case.case);
    }
}

// --- Each way into each state

#[test]
fn every_kind_counts() {
    let mut core = Core::new();
    let seat = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let identity = r#"{"chain":[["person","ben"]]}"#;
    let who = core.put(BEN, Kind::Identity, identity, &[], |_| ());
    core.hand_over(BEN, CLEO);
    let two = core.note(CLEO, &[]);
    let see = core.relate(CLEO, two, Rel::See, one);
    let gone = core.delete(CLEO, one);
    core.delete(ANA, who);
    let first = core.put(ANA, Kind::Ask, ASK, &[two], |_| ());
    core.put(CLEO, Kind::Ask, ASK_NO_MORE, &[two, first], |_| ());
    core.expect(&[], &[two]);
    core.remove(ANA, seat, &[two]);
    // The removal does not name what Cleo wrote after that note, so the first
    // note is not deleted.
    let last = core.next[&CLEO].0;
    core.expect(
        &[
            (see, AfterRemoval),
            (gone, AfterRemoval),
            (last, AfterRemoval),
        ],
        &[one, two],
    );
}

#[test]
fn a_genesis_entry_that_does_not_start_from_nothing_admits_nobody() {
    let changes: [fn(&mut Header); 4] = [
        |h| h.seq = 1,
        |h| h.behind = 1,
        |h| h.prev = Id([1; 32]),
        |h| h.parents = vec![Id([1; 32])],
    ];
    for change in changes {
        let mut core = Core::starting(change);
        let genesis = core.id;
        let note = core.note(ANA, &[]);
        core.expect(&[(genesis, Unadmitted), (note, Unadmitted)], &[]);
    }
}

#[test]
fn an_entry_waits_for_everything_it_links_to() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let root = core.note(ANA, &[]);
    let missing = core.note(ANA, &[root]);
    let next = core.note(ANA, &[root]);
    let over = core.note(BEN, &[missing]);
    let further = core.note(BEN, &[root]);
    core.expect(&[], &[next, over, further]);
    // `next` lacks its writer's previous entry, `over` a parent, and `further`
    // links to one that waits.
    let copy = core.without(&[missing]);
    copy.expect(&[(next, Waits), (over, Waits), (further, Waits)], &[root]);
    // Waiting comes before everything else that is wrong.
    let stranger = core.raw(DAN, 3, NOTE, &[missing], |h| h.height = 77);
    core.expect(&[(stranger, Unadmitted)], &[next, over, further]);
    let waiting = [
        (next, Waits),
        (over, Waits),
        (further, Waits),
        (stranger, Waits),
    ];
    core.without(&[missing]).expect(&waiting, &[root]);
}

#[test]
fn a_core_without_its_genesis_entry_waits() {
    let mut core = Core::new();
    let note = core.note(ANA, &[]);
    let file = core.without(&[core.id]).export();
    assert_eq!(Reading::of(&file).uncounted(), [(note, Waits)]);
    // A copy that has the first entry takes such a file. Read by itself it is
    // refused.
    let why = "the first entry of the core is missing";
    assert_eq!(read_alone(&file).unwrap_err(), (2, why.into()));
    if let Some(said) = program(&[file]) {
        assert_eq!(said, [format!("line 2: {why}. Nothing was read.\n")]);
    }
}

#[test]
fn what_links_to_an_unadmitted_entry_falls_with_it() {
    let mut core = Core::new();
    let root = core.note(ANA, &[]);
    let bad = core.raw(DAN, 3, NOTE, &[root], |_| ());
    let over = core.raw(ANA, 3, NOTE, &[bad], |_| ());
    let after = core.raw(ANA, 3, NOTE, &[], |h| {
        (h.prev, h.seq, h.height) = (over, h.seq + 1, h.height + 2);
    });
    let good = core.note(ANA, &[root]);
    let fallen = [bad, over, after].map(|id| (id, Unadmitted));
    core.expect(&fallen, &[good]);
}

#[test]
fn a_height_is_one_more_than_the_highest_below() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let high = core.note(ANA, &[]);
    let high = core.note(ANA, &[high]);
    let mut bad = Vec::new();
    // Over what its writer wrote before, and over a parent above that.
    for (by, over) in [(ANA, vec![]), (BEN, vec![high])] {
        for height in [1, 3, 5, u32::MAX] {
            let right = core.header(&high).unwrap().height + 1;
            assert_eq!(right, 4);
            bad.push(core.raw(by, 3, NOTE, &over, |h| h.height = height));
        }
    }
    let good = core.note(BEN, &[high]);
    assert_eq!(core.header(&good).unwrap().height, 4);
    let bad: Vec<_> = bad.into_iter().map(|id| (id, Unadmitted)).collect();
    core.expect(&bad, &[good]);
}

#[test]
fn a_first_entry_follows_the_one_that_let_its_key_in() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let root = core.note(ANA, &[]);
    let mut bad = Vec::new();
    // After an entry that lets nobody in, and after one for another key.
    for prev in [core.id, root, ben] {
        bad.push(core.raw(CLEO, 3, NOTE, &[root], |h| h.prev = prev));
    }
    let good = core.note(BEN, &[root]);
    let bad: Vec<_> = bad.into_iter().map(|id| (id, Unadmitted)).collect();
    core.expect(&bad, &[good]);
}

#[test]
fn an_entry_that_may_not_let_a_key_in_lets_none_in() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let not_his = core.let_in(BEN, CLEO, Role::Writer);
    let one = core.note(CLEO, &[]);
    let words = words(&Payload::Writer(LetIn::Added {
        key: public(DAN),
        role: Role::Writer,
        label: "dan".into(),
    }));
    let newer = words.replacen('{', r#"{"a_later_key":1,"#, 1);
    let unknown = core.put(ANA, Kind::Writer, &newer, &[], |_| ());
    core.next.insert(DAN, (unknown, 0));
    let two = core.note(DAN, &[]);
    // Whoever wrote the entries that do not count goes on.
    let goes_on = [core.note(ANA, &[]), core.note(BEN, &[])];
    core.expect(
        &[
            (not_his, NotPermitted),
            (one, Unadmitted),
            (unknown, NotUnderstood),
            (two, Unadmitted),
        ],
        &goes_on,
    );
}

#[test]
fn an_entry_follows_its_writers_previous_one() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let ben = core.note(BEN, &[]);
    let one = core.note(ANA, &[]);
    let bad = [
        core.raw(ANA, 3, NOTE, &[], |h| h.seq += 1),
        core.raw(ANA, 3, NOTE, &[], |h| h.seq -= 1),
        core.raw(ANA, 3, NOTE, &[], |h| h.seq = u32::MAX),
        // The right number, after somebody else's entry.
        core.raw(ANA, 3, NOTE, &[one], |h| (h.prev, h.seq) = (ben, 1)),
    ];
    core.expect(&bad.map(|id| (id, Unadmitted)), &[ben, one]);
}

#[test]
fn a_key_that_handed_its_seat_over_is_done() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    // Not understood, so nothing was handed over.
    let labelled = words(&Payload::Writer(LetIn::Continues { key: public(DAN) }));
    let labelled = labelled.replacen("}", r#","label":"boss"}"#, 1);
    let boss = core.put(BEN, Kind::Writer, &labelled, &[], |_| ());
    core.next.insert(DAN, (boss, 0));
    let not_let_in = core.note(DAN, &[]);
    let one = core.note(BEN, &[]);
    core.hand_over(BEN, CLEO);
    let after = core.note(BEN, &[one]);
    let two = core.note(CLEO, &[one]);
    core.expect(
        &[
            (boss, NotUnderstood),
            (not_let_in, Unadmitted),
            (after, Unadmitted),
        ],
        &[two],
    );
}

#[test]
fn a_note_goes_behind_only_where_that_changes_nothing_else() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let old = core.note(ANA, &[]);
    let new = core.note(ANA, &[old]);
    let apart = core.note(BEN, &[]);
    let see = core.relate(BEN, apart, Rel::See, old);
    let mut bad = Vec::new();
    let mut behind = |core: &mut Core, parents: &[Id], at: u8| {
        bad.push(core.raw(ANA, 3, NOTE, &ascending(parents), |h| h.behind = at));
    };
    let place = |parents: &[Id], of: Id| {
        let at = ascending(parents).iter().position(|p| *p == of);
        1 + at.unwrap() as u8
    };
    // No such parent, none at all, one too many, and one that is not a note.
    behind(&mut core, &[new], 2);
    behind(&mut core, &[], 1);
    behind(
        &mut core,
        &[old, new, apart],
        place(&[old, new, apart], new),
    );
    behind(&mut core, &[see], 1);
    behind(&mut core, &[new, see], place(&[new, see], new));
    // Over what the note above does not stand over: a concurrent note, or one
    // that is itself above.
    behind(&mut core, &[new, apart], place(&[new, apart], new));
    behind(&mut core, &[old, new], place(&[old, new], old));
    bad.push(core.raw(ANA, 3, NOTE, &[new, new], |h| h.behind = 1));
    // What was built on one falls with it, and an honest note beside it stands.
    let last = *bad.last().unwrap();
    let height = core.header(&last).unwrap().height + 1;
    bad.push(core.raw(BEN, 3, NOTE, &[last], |h| h.height = height));

    let between = core.late(ANA, new, &[old]);
    let bad: Vec<_> = bad.into_iter().map(|id| (id, Unadmitted)).collect();
    core.expect(&bad, &[new, apart]);
    assert_eq!(Reading::of(&core.export()).state(&between), State::Counts);
}

#[test]
fn what_a_removed_seat_let_in_goes_with_it() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    let kept = core.let_in(BEN, CLEO, Role::Writer);
    let one = core.note(CLEO, &[]);
    let late = core.let_in(BEN, DAN, Role::Writer);
    let two = core.note(DAN, &[]);
    core.expect(&[], &[one, two]);
    core.remove(ANA, ben, &[kept]);
    core.expect(&[(late, AfterRemoval), (two, AfterRemoval)], &[one]);
}

#[test]
fn a_writer_who_does_what_an_owner_may_loses_only_that_entry() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let cleo = core.let_in(ANA, CLEO, Role::Writer);
    let one = core.note(CLEO, &[]);
    let bad = [
        core.let_in(BEN, DAN, Role::Writer),
        core.remove(BEN, cleo, &[one]),
        // Not even its own seat.
        core.remove(BEN, ben, &[ben]),
    ];
    let two = core.note(BEN, &[one]);
    core.expect(&bad.map(|id| (id, NotPermitted)), &[two]);
}

#[test]
fn an_owner_removes_only_those_who_came_after() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    let cleo = core.let_in(ANA, CLEO, Role::Owner);
    let one = core.note(BEN, &[]);
    let bad = [
        core.remove(CLEO, ben, &[one]),
        core.remove(CLEO, cleo, &[cleo]),
    ];
    let two = core.note(CLEO, &[one]);
    core.expect(&bad.map(|id| (id, NotPermitted)), &[two]);
    core.remove(BEN, cleo, &[cleo]);
    let mut cut: Vec<_> = bad.map(|id| (id, NotPermitted)).into();
    cut.push((two, AfterRemoval));
    core.expect(&cut, &[one]);
}

#[test]
fn a_later_owner_removes_an_earlier_writer() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    core.let_in(ANA, CLEO, Role::Owner);
    let one = core.note(BEN, &[]);
    let two = core.note(BEN, &[one]);
    core.remove(CLEO, ben, &[one]);
    core.expect(&[(two, AfterRemoval)], &[one]);
}

#[test]
fn nobody_removes_the_creator() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Owner);
    let one = core.note(ANA, &[]);
    let genesis = core.id;
    let bad = [
        core.remove(BEN, genesis, &[genesis]),
        core.remove(BEN, genesis, &[one]),
        core.remove(ANA, genesis, &[one]),
    ];
    let two = core.note(ANA, &[one]);
    core.expect(&bad.map(|id| (id, NotPermitted)), &[two]);
}

#[test]
fn a_form_this_version_does_not_know_is_kept_and_not_used() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let cleo = core.let_in(ANA, CLEO, Role::Writer);
    let [a, b] = {
        let one = core.note(ANA, &[]);
        let two = core.note(ANA, &[one]);
        <[Id; 2]>::try_from(ascending(&[one, two])).unwrap()
    };
    let identity = r#"{"chain":[["person","ana"]]}"#;
    let who = core.put(ANA, Kind::Identity, identity, &[], |_| ());
    let ask = core.put(ANA, Kind::Ask, ASK, &[a], |_| ());
    let head = core.note(BEN, &[a, b]);
    let let_in = words(&Payload::Writer(LetIn::Continues { key: public(DAN) }));
    let see = r#"{"rel":"see"}"#;
    let removal = |seat| words(&Payload::WriterRemoved(Removed { seat, epoch: 0 }));
    let mut bad = Vec::new();
    let mut form = |kind: u8, words: &str, parents: &[Id]| {
        // Each follows the one before, which holds its place in the chain.
        let id = core.raw(ANA, kind, words, parents, |_| ());
        core.follow(ANA, id);
        bad.push(id);
    };
    // A kind of a later version.
    form(8, NOTE, &[]);
    // How many links, in what order, and to what.
    form(1, &let_in, &[a]);
    form(6, identity, &[a]);
    form(3, NOTE, &[b, a]);
    form(3, NOTE, &[a, a]);
    form(3, NOTE, &[ben]);
    form(4, see, &[a]);
    form(4, see, &[a, a]);
    form(4, see, &[a, who]);
    form(5, "{}", &[]);
    form(5, "{}", &[a, b]);
    form(5, "{}", &[ben]);
    form(7, ASK, &[]);
    form(7, ASK, &[who]);
    form(7, ASK, &[a, b]);
    // One about another note.
    form(7, ASK, &[b, ask]);
    form(7, ASK, &[a, ask, ask]);
    form(2, &removal(ben), &[]);
    // A seat that is not one, one that another entry is of, and two seats.
    form(2, &removal(a), &[a]);
    form(2, &removal(ben), &[a]);
    form(2, &removal(ben), &[cleo]);
    form(2, &removal(ben), &ascending(&[ben, cleo]));
    form(2, &removal(cleo), &[head]);
    // The words.
    form(3, r#"{"story":"no type","subject":"s"}"#, &[]);
    form(
        3,
        &NOTE.replace('}', r#","updated":1,"written_by":[["person","x"]]}"#),
        &[],
    );
    form(4, r#"{"rel":"disputes"}"#, &[a, b]);
    form(6, "{}", &[]);
    form(7, "{}", &[a]);
    form(7, &ASK.replace("first", "second"), &[a]);
    form(2, &removal(ben).replace("epoch", "from_epoch"), &[ben]);
    let behind = core.raw(ANA, 5, "{}", &[a], |h| h.behind = 1);
    bad.push(behind);
    let next = core.note(ANA, &[head]);
    let bad: Vec<_> = bad.into_iter().map(|id| (id, NotUnderstood)).collect();
    core.expect(&bad, &[next]);
}

/// Without its words nobody can see that a note was not understood. It has no
/// say on its subject either way.
#[test]
fn a_note_whose_words_are_gone_is_judged_by_its_header() {
    let mut core = Core::new();
    let one = core.note(ANA, &[]);
    let bad = core.put(ANA, Kind::Note, r#"{"story":1}"#, &[one], |_| ());
    core.expect(&[(bad, NotUnderstood)], &[one]);
    let two = core.note(ANA, &[bad]);
    core.expect(&[(bad, NotUnderstood)], &[two]);
    core.erase(bad);
    core.expect(&[], &[two]);
    // A note on its header alone is still not a note over a writer entry.
    let writer = core.let_in(ANA, BEN, Role::Writer);
    let wrong = core.put(ANA, Kind::Note, NOTE, &[writer], |_| ());
    core.erase(wrong);
    core.expect(&[(wrong, NotUnderstood)], &[two]);
}

// --- Attacks, and accidents that look like one

/// A removal by key would reach the creator's own seat.
#[test]
fn the_creators_key_let_in_twice_does_not_expose_the_creator() {
    let mut core = Core::new();
    core.let_in(ANA, EVE, Role::Owner);
    let next = core.next[&ANA];
    let again = core.let_in(EVE, ANA, Role::Writer);
    core.next.insert(ANA, next);
    core.remove(EVE, again, &[again]);
    let note = core.note(ANA, &[]);
    core.expect(&[], &[note]);
    // From the second seat the same key writes nothing any more.
    core.next.insert(ANA, (again, 0));
    let second = core.note(ANA, &[note]);
    core.expect(&[(second, AfterRemoval)], &[note]);
    let cuts = Reading::of(&core.export()).cuts();
    let seats: Vec<_> = cuts.seats().collect();
    assert_eq!(seats, [(&again, &BTreeSet::from([again]))]);
}

#[test]
fn a_removed_member_does_not_return_with_the_invite_key() {
    let mut core = Core::new();
    // Cleo's machine takes the seat over from the key in the invite line.
    let seat = core.let_in(ANA, DAN, Role::Writer);
    let invite = core.next[&DAN];
    core.hand_over(DAN, CLEO);
    let one = core.note(CLEO, &[]);
    core.remove(ANA, seat, &[one]);
    core.expect(&[], &[one]);
    core.next.insert(DAN, invite);
    let again = core.hand_over(DAN, EVE);
    let two = core.note(EVE, &[one]);
    core.expect(&[(again, AfterRemoval), (two, AfterRemoval)], &[one]);
}

#[test]
fn a_removed_member_does_not_return_with_a_key_it_handed_over() {
    let mut core = Core::new();
    let seat = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let old = core.next[&BEN];
    core.hand_over(BEN, CLEO);
    let two = core.note(CLEO, &[one]);
    core.next.insert(BEN, old);
    // Until the seat is removed, the old key counts on a branch of its own.
    let three = core.note(BEN, &[one]);
    core.expect(&[], &[two, three]);
    core.remove(ANA, seat, &[two]);
    core.expect(&[(three, AfterRemoval)], &[two]);
    let four = core.hand_over(BEN, DAN);
    let five = core.note(DAN, &[two]);
    let cut = [three, four, five].map(|id| (id, AfterRemoval));
    core.expect(&cut, &[two]);
}

/// A note at the greatest height would leave no room above it.
#[test]
fn a_height_nobody_checked_is_not_passed_on() {
    let mut core = Core::new();
    let one = core.note(ANA, &[]);
    let thrown = core.raw(EVE, 3, NOTE, &[one], |h| {
        (h.seq, h.height) = (7, u32::MAX - 1);
    });
    let over = core.raw(ANA, 3, NOTE, &[thrown], |_| ());
    assert_eq!(core.header(&over).unwrap().height, u32::MAX);
    let two = core.note(ANA, &[one]);
    core.expect(&[(thrown, Unadmitted), (over, Unadmitted)], &[two]);
}

#[test]
fn a_deletion_signed_after_the_removal_erases_nothing() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let gone = core.note(ANA, &[one]);
    let before = core.delete(BEN, gone);
    core.remove(ANA, ben, &[before]);
    let two = core.note(ANA, &[one]);
    let after = core.delete(BEN, two);
    core.expect(&[(after, AfterRemoval)], &[two]);
}

#[test]
fn two_owners_who_remove_each_other_leave_one_answer() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    let cleo = core.let_in(ANA, CLEO, Role::Owner);
    let one = core.note(BEN, &[]);
    let two = core.note(CLEO, &[]);
    // Cleo came later, so hers was never permitted.
    let hers = core.remove(CLEO, ben, &[one]);
    core.remove(BEN, cleo, &[two]);
    core.expect(&[(hers, NotPermitted)], &[one, two]);
}

#[test]
fn a_removed_owner_removes_nobody() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    let cleo = core.let_in(ANA, CLEO, Role::Owner);
    let one = core.note(BEN, &[]);
    let two = core.note(CLEO, &[one]);
    core.remove(ANA, ben, &[one]);
    // From before its removal, with a lower height than that has.
    core.next.insert(BEN, (ben, 0));
    let back = core.remove(BEN, cleo, &[cleo]);
    assert!(core.header(&back).unwrap().height <= core.header(&two).unwrap().height);
    core.expect(&[(back, AfterRemoval)], &[two]);
}

#[test]
fn a_second_removal_can_keep_more() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let two = core.note(BEN, &[one]);
    let three = core.note(BEN, &[two]);
    core.remove(ANA, ben, &[one]);
    core.expect(&[(two, AfterRemoval), (three, AfterRemoval)], &[one]);
    core.remove(ANA, ben, &[two]);
    core.expect(&[(three, AfterRemoval)], &[two]);
    // One that keeps less takes nothing back.
    core.remove(ANA, ben, &[ben]);
    core.expect(&[(three, AfterRemoval)], &[two]);
    let cuts = Reading::of(&core.export()).cuts();
    let seats: Vec<_> = cuts.seats().collect();
    assert_eq!(seats, [(&ben, &BTreeSet::from([ben, one, two]))]);
}

/// Ana made the core on her laptop, and Ben is her desktop. The laptop is lost. What it
/// signs from then on is worth nothing, whoever it lets in and whomever it removes.
#[test]
fn the_computer_that_made_a_core_can_be_taken_out() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Owner);
    let named = core.names(ANA, BEN);
    let before = core.note(ANA, &[]);
    let cleo = core.let_in(ANA, CLEO, Role::Writer);
    let hers = core.note(BEN, &[before]);
    let last = core.next[&ANA].0;
    let out = core.leave_out(BEN, last);
    core.expect(&[], &[hers]);
    assert!(Reading::of(&core.export()).cuts().takes_out(&out));

    // Whoever has it writes over her note, lets somebody in and turns Cleo out.
    let theirs = core.note(ANA, &[hers]);
    let thief = core.let_in(ANA, DAN, Role::Owner);
    let by_thief = core.note(DAN, &[theirs]);
    let removal = core.remove(ANA, cleo, &[cleo]);
    let late = core.names(ANA, DAN);
    let after = [theirs, thief, by_thief, removal, late].map(|id| (id, AfterRemoval));
    core.expect(&after, &[hers]);
    // The one they let in does not say how long the laptop counts.
    let again = core.leave_out(DAN, late);
    let after = [&after[..], &[(again, AfterRemoval)]].concat();
    core.expect(&after, &[hers]);
    // Cleo goes on.
    let hers = core.note(CLEO, &[hers]);
    core.expect(&after, &[hers]);
    // Nobody erases that it is out.
    let erases = [out, named].map(|id| (core.delete(CLEO, id), NotPermitted));
    let after = [&after[..], &erases[..]].concat();
    core.expect(&after, &[hers]);

    // It takes the laptop to have said that they are one person's, and an owner to say this.
    let mut core = core.without(&[named, late]);
    core.next.insert(ANA, (core.id, 1));
    assert!(!Reading::of(&core.export()).cuts().takes_out(&out));
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    core.names(ANA, BEN);
    core.let_in(ANA, CLEO, Role::Owner);
    let last = core.next[&ANA].0;
    core.leave_out(BEN, last);
    core.leave_out(CLEO, last);
    let note = core.note(ANA, &[]);
    core.expect(&[], &[note]);
}

/// Each of a person's two computers says that the other is lost, and neither knew. One of
/// them is with a thief, and nothing signed here shows which. So neither goes on, and what
/// each had said before stays.
#[test]
fn of_two_computers_that_take_each_other_out_neither_goes_on() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    core.names(ANA, BEN);
    core.let_in(ANA, CLEO, Role::Owner);
    let one = core.note(BEN, &[]);
    let last = core.next[&ANA].0;
    let out = core.leave_out(BEN, last);
    let removal = core.remove(ANA, ben, &[one]);
    let two = core.note(BEN, &[one]);
    let three = core.note(ANA, &[one]);
    let four = core.note(CLEO, &[one]);
    let gone = [out, removal, two, three].map(|id| (id, AfterRemoval));
    core.expect(&gone, &[four]);
    // The third computer, or whoever else owns the core, still can do what an owner does.
    let new = core.let_in(CLEO, DAN, Role::Owner);
    assert_eq!(Reading::of(&core.export()).state(&new), State::Counts);

    // One that had been removed, and knew it, takes nobody out.
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Owner);
    core.names(ANA, BEN);
    let one = core.note(BEN, &[]);
    let removal = core.remove(ANA, ben, &[one]);
    let out = core.leave_out(BEN, removal);
    let two = core.note(ANA, &[one]);
    core.expect(&[(out, AfterRemoval)], &[two]);
}

#[test]
fn a_removal_waits_for_the_entries_it_names() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let two = core.note(BEN, &[one]);
    let late = core.note(BEN, &[two]);
    let removal = core.remove(ANA, ben, &[two]);
    core.expect(&[(late, AfterRemoval)], &[two]);
    let copy = core.without(&[two, late]);
    copy.expect(&[(removal, Waits)], &[one]);
}

#[test]
fn a_copied_ledger_forks_and_both_branches_count() {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(BEN, &[]);
    let copied = core.next[&BEN];
    let two = core.note(BEN, &[one]);
    core.next.insert(BEN, copied);
    let three = core.note(BEN, &[one]);
    core.expect(&[], &[two, three]);
    // Each copy goes on with a key of its own, in the same seat.
    core.hand_over(BEN, CLEO);
    core.next.insert(BEN, (two, 2));
    core.hand_over(BEN, DAN);
    let four = core.note(CLEO, &[three]);
    let five = core.note(DAN, &[two, four]);
    core.expect(&[], &[five]);
}

// --- What notes say about each other

/// A core with two owners' notes that nobody has settled.
fn two_heads() -> (Core, Id, Id) {
    let mut core = Core::new();
    core.let_in(ANA, BEN, Role::Writer);
    let [a, b] = [ANA, BEN].map(|by| core.note(by, &[]));
    (core, a, b)
}

#[test]
fn a_replaced_head_closes_the_subject() {
    let (mut core, a, b) = two_heads();
    core.expect(&[], &[a, b]);
    core.relate(ANA, a, Rel::See, b);
    core.expect(&[], &[a, b]);
    core.relate(ANA, a, Rel::Replaces, b);
    core.expect(&[], &[a]);
    let settles = core.note(BEN, &[a, b]);
    core.expect(&[], &[settles]);
}

/// Ana has written much more than Ben, so his entries have lower places than
/// hers. His correction links to what it corrects, and stands above it.
#[test]
fn a_relation_is_corrected_by_whoever_has_seen_it() {
    let (mut core, a, b) = two_heads();
    for _ in 0..5 {
        core.note_on(ANA, "another", &[], &[]);
    }
    let was = core.relate(ANA, a, Rel::Replaces, b);
    core.expect(&[], &[a]);
    let mut unseen = core.without(&[]);
    unseen.relate(BEN, a, Rel::Unrelated, b);
    unseen.expect(&[], &[a]);
    let now = core.correct(BEN, was, Rel::Unrelated);
    core.expect(&[], &[a, b]);
    core.correct(ANA, now, Rel::Replaces);
    core.expect(&[], &[a]);
    // What is corrected is a relation, about the same two notes in the same
    // order.
    let words = r#"{"rel":"see"}"#;
    let both = core.note_on(BEN, "another", &[], &[a, b]);
    let over = ascending(&[a, b]);
    let wrong = [[b, a, now], [a, b, a], [over[0], over[1], both]];
    let wrong = wrong.map(|parents| core.put(BEN, Kind::Relation, words, &parents, |_| ()));
    core.expect(&wrong.map(|id| (id, NotUnderstood)), &[a]);
}

#[test]
fn a_circle_of_replacements_stays_open() {
    let (mut core, a, b) = two_heads();
    core.relate(ANA, a, Rel::Replaces, b);
    core.relate(BEN, b, Rel::Replaces, a);
    core.expect(&[], &[a, b]);

    let c = core.note(ANA, &[]);
    core.expect(&[], &[a, b, c]);
    let mut core3 = core.without(&[]);
    core3.relate(BEN, b, Rel::See, a);
    core3.relate(BEN, b, Rel::Replaces, c);
    core3.relate(ANA, c, Rel::Replaces, a);
    core3.expect(&[], &[a, b, c]);
    // One from outside replaces all of it.
    let outside = core3.note_on(BEN, "another", &[(Rel::Replaces, b)], &[b]);
    core3.expect(&[], &[]);
    core3.delete(ANA, outside);
    core3.expect(&[], &[a, b, c]);
}

#[test]
fn a_note_does_not_replace_itself() {
    let (mut core, a, b) = two_heads();
    let words = r#"{"rel":"replaces"}"#;
    let itself = core.put(ANA, Kind::Relation, words, &[a, a], |_| ());
    core.expect(&[(itself, NotUnderstood)], &[a, b]);
}

#[test]
fn a_note_that_does_not_count_or_is_deleted_replaces_nothing() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let a = core.note(ANA, &[]);
    let b = core.note_on(ANA, "s", &[(Rel::Replaces, a)], &[a]);
    core.expect(&[], &[b]);
    core.delete(ANA, b);
    core.expect(&[], &[a]);
    core.remove(ANA, ben, &[ben]);
    let c = core.note_on(BEN, "s", &[(Rel::Replaces, a)], &[a]);
    core.expect(&[(c, AfterRemoval)], &[a]);
}

// --- Heads

#[test]
fn an_absent_project_is_an_empty_one() {
    let (mut core, a, b) = two_heads();
    let empty = NOTE.replacen('{', r#"{"project":"","#, 1);
    let c = core.put(BEN, Kind::Note, &empty, &[a, b], |_| ());
    core.expect(&[], &[c]);
    let other = NOTE.replacen('{', r#"{"project":"other","#, 1);
    let d = core.put(BEN, Kind::Note, &other, &[c], |_| ());
    let reading = Reading::of(&core.export());
    let subject = |project: &str| (project.to_string(), "s".to_string());
    let expected = [(subject(""), vec![c]), (subject("other"), vec![d])];
    assert_eq!(reading.subjects(), expected.into());
    assert_agrees(&[core.export()]);
}

#[test]
fn a_way_between_two_notes_leads_through_anything() {
    let mut core = Core::new();
    let ben = core.let_in(ANA, BEN, Role::Writer);
    let one = core.note(ANA, &[]);
    let deleted = core.note(ANA, &[one]);
    core.delete(ANA, deleted);
    let elsewhere = core.note_on(ANA, "another", &[], &[deleted]);
    let malformed = core.put(ANA, Kind::Note, r#"{"story":1}"#, &[elsewhere], |_| ());
    core.remove(ANA, ben, &[ben]);
    let cut = core.note(BEN, &[malformed]);
    let bad = [(malformed, NotUnderstood), (cut, AfterRemoval)];
    core.expect(&bad, &[one]);
    let two = core.note(ANA, &[cut]);
    core.expect(&bad, &[two]);
}

#[test]
fn late_notes_leave_one_head_when_the_note_above_is_deleted() {
    let mut core = Core::new();
    let old = core.note(ANA, &[]);
    let head = core.note(ANA, &[old]);
    let one = core.late(ANA, head, &[old]);
    let two = core.late(ANA, head, &[one]);
    let three = core.late(ANA, two, &[one]);
    core.expect(&[], &[head]);
    core.delete(ANA, head);
    core.erase(head);
    core.expect(&[], &[two]);
    core.delete(ANA, two);
    core.expect(&[], &[three]);
}

/// A late note cannot settle what its writer had not seen settled.
#[test]
fn a_late_note_does_not_hide_a_concurrent_one() {
    let (mut core, a, b) = two_heads();
    let above = core.note(BEN, &[b]);
    core.late(ANA, above, &[b]);
    core.expect(&[], &[a, above]);
    let wrong = core.late(ANA, above, &[a]);
    core.expect(&[(wrong, Unadmitted)], &[a, above]);
}

// --- Cores nobody thought of

/// A fixed sequence of numbers, each below the one asked for.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % below as u64) as usize
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.roll(from.len())]
    }
}

/// Entries by six keys that link to whatever is there. Most are what an honest
/// writer makes, and some break a rule. Then a few go missing, or lose their
/// words.
fn random_core(seed: u64) -> Core {
    let mut dice = Dice(seed);
    let mut core = Core::new();
    let mut notes = vec![core.note(ANA, &[])];
    let (mut seats, mut relations) = (vec![core.id], vec![]);
    for new in [BEN, CLEO] {
        let role = dice.pick(&[Role::Owner, Role::Writer]);
        seats.push(core.let_in(ANA, new, role));
        if role == Role::Owner {
            core.names(ANA, new);
        }
    }
    for _ in 0..45 {
        let all: Vec<Id> = core.entries.iter().map(|(id, _)| *id).collect();
        let mut keys: Vec<u8> = core.next.keys().copied().collect();
        keys.sort();
        let by = dice.pick(&keys);
        let recent = &notes[notes.len().saturating_sub(8)..];
        let over: Vec<Id> = (0..dice.roll(4)).map(|_| dice.pick(recent)).collect();
        let (one, two, any) = (dice.pick(&notes), dice.pick(recent), dice.pick(&all));
        let rel = dice.pick(&[Rel::Replaces, Rel::Replaces, Rel::See]);
        let role = dice.pick(&[Role::Owner, Role::Writer]);
        let other = 1 + dice.roll(6) as u8;
        // What may break a rule is seldom built on, or little else would count.
        let before = core.next.clone();
        let seldom = dice.roll(8) == 0;
        match dice.roll(20) {
            0..=6 => {
                let refs = over.first().map(|to| (rel, *to));
                let subject = dice.pick(&["s", "s", "t"]);
                notes.push(core.note_on(by, subject, refs.as_slice(), &over));
            }
            // Behind one note, and over another that may be anywhere.
            7 => {
                let late = core.late(by, two, &[one]);
                if seldom {
                    notes.push(late);
                } else {
                    core.next = before;
                }
            }
            8 | 9 => {
                let under = |lower: &Id| unwrap(stands_over(two, *lower, |n| core.links(n)));
                let lower: Vec<Id> = notes.iter().copied().filter(under).collect();
                let lower = lower.get(dice.roll(1 + lower.len()));
                notes.push(core.late(by, two, lower.copied().as_slice()));
            }
            10 => {
                seats.push(core.let_in(by, other, role));
                if by != ANA && !seldom {
                    core.next = before;
                }
            }
            11 => drop(core.hand_over(by, other)),
            12 | 13 => {
                // Mostly after entries of that seat, or the one that made it.
                let seat = dice.pick(&seats);
                let its = |id: &Id| {
                    let mut chain =
                        std::iter::successors(Some(*id), |id| core.header(id).map(|h| h.prev));
                    chain.any(|id| id == seat)
                };
                let its: Vec<Id> = all.iter().copied().filter(its).collect();
                let mut last = vec![dice.pick(&its), dice.pick(&its)];
                last.extend((dice.roll(8) == 0).then_some(any));
                core.remove(by, seat, &last);
            }
            14 => drop(core.delete(by, dice.pick(&[one, two]))),
            15 => relations.push(core.relate(by, one, rel, two)),
            // What a person says of their computers, mostly as crag says it.
            16 => {
                let whose = [ANA, by][usize::from(seldom)];
                let last = core.next.get(&ANA).map_or(any, |(id, _)| *id);
                match dice.roll(3) {
                    0 => drop(core.names(whose, other)),
                    _ => {
                        let whose = [dice.pick(&[BEN, CLEO]), by][usize::from(seldom)];
                        core.leave_out(whose, dice.pick(&[last, last, last, one, any]));
                    }
                }
            }
            17 if dice.roll(2) == 0 => {
                let was = core.header(&any).unwrap();
                let parents = match was.parents.first() {
                    // Mostly about the same note as the ask it corrects.
                    Some(note) if was.kind == Kind::Ask as u8 && !seldom => vec![*note, any],
                    _ => vec![one],
                };
                core.put(by, Kind::Ask, ASK, &parents, |_| ());
            }
            17 if !relations.is_empty() => {
                relations.push(core.correct(by, dice.pick(&relations), rel));
            }
            // Goes on from an older entry, as a restored ledger does.
            18 => {
                let its = |id: &Id| core.header(id).unwrap().writer == public(by);
                let its: Vec<Id> = all.iter().copied().filter(its).collect();
                if !its.is_empty() {
                    core.follow(by, dice.pick(&its));
                }
            }
            _ => {
                let kind = 1 + dice.roll(8) as u8;
                let what = dice.roll(8);
                let bad = core.raw(by, kind, NOTE, &[any], |h| match what {
                    0 => h.height += 1,
                    1 => h.height = (h.height - 1).max(1),
                    2 => h.seq += 1,
                    3 => h.prev = any,
                    4 => h.behind = 1,
                    _ => {}
                });
                if seldom {
                    core.follow(by, bad);
                }
                if kind == 3 && dice.roll(8) == 0 {
                    notes.push(bad);
                }
            }
        }
    }
    for id in notes {
        if dice.roll(12) == 0 {
            core.erase(id);
        }
    }
    let late: Vec<Id> = core.entries[30..].iter().map(|(id, _)| *id).collect();
    let missing: Vec<Id> = (0..dice.roll(3)).map(|_| dice.pick(&late)).collect();
    core.without(&missing)
}

#[test]
fn random_cores_are_read_alike() {
    let files: Vec<Vec<u8>> = (0..100).map(|seed| random_core(seed).export()).collect();
    // They are worth comparing only when they hold enough of everything.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = 0;
    for file in &files {
        let reading = Reading::of(file);
        let cuts = reading.cuts();
        let said = reading.held.keys().filter(|id| cuts.takes_out(id));
        out += usize::from(said.count() > 0);
        for held in reading.held.values() {
            *seen.entry(format!("{:?}", held.judged.state)).or_default() += 1;
        }
        for heads in reading.subjects().values() {
            let several = ["settled", "open"][usize::from(heads.len() > 1)];
            *seen.entry(several.into()).or_default() += 1;
        }
    }
    assert_eq!(seen.len(), 8, "{seen:?}");
    assert!(seen.values().all(|n| *n >= 40), "{seen:?}");
    assert!(out >= 10, "the first computer is out in {out}");
    assert_agrees(&files);
}
