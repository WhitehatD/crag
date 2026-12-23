//! Whole ledgers that write, copy and exchange cores.
//!
//! A [`Machine`] saves, relates and deletes through the functions the commands
//! use, and does what removing comes down to. Entries go from one to another
//! through [`accept`], as in a sync or an import.

use super::*;
use crate::refs::{Ref, Relation};
use crate::store::schema;
use crag_crypto::encoding::hex;
use crag_record::{line, Draft, Late, LetIn, Link, Place, Rel, Removed, Role};
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Who asked to be asked first, and about what.
mod asks;
/// What an entry costs, on disk and in work.
mod cost;
/// The decisions about files.
mod decisions;
/// Notes that have no entry: signing, relating, deleting and moving them.
mod enter;
/// Cores as files, the full check, and what a person is shown.
mod files;
/// A core as it was on a day.
mod past;
/// Whose computers are whose, and what an agent is told of who wrote a note.
mod people;
/// Saving a note, and the notes that do not count.
mod save;
/// Letting machines in and ending their seats, and what a server has.
mod share;
/// Who should have a core's keys.
mod team;

// --- A ledger, and what is done in it

struct Machine {
    conn: Connection,
    install: Install,
    core: i64,
}

/// A name for `CRAG_WRITER_KEY`: the seed that is 32 times this byte.
fn seed(of: u8) -> String {
    hex(&[of; 32])
}

fn public(of: u8) -> [u8; 32] {
    let key = crag_crypto::ed25519::SigningKey::from_seed(&[of; 32]).unwrap();
    *key.verifying_key().as_bytes()
}

fn ledger() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    schema::ensure(&conn).unwrap();
    pack(&conn);
    conn
}

/// Takes the tables of older versions away, as every ledger loses them.
fn pack(conn: &Connection) {
    while crate::moving::step(conn, crate::Deadline::never()).unwrap() {}
}

/// An empty folder of its own, removed with it.
struct Folder(PathBuf);

/// A number no other call gives.
fn next() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Folder {
    fn new() -> Folder {
        let name = format!("crag-record-{}-{}", std::process::id(), next());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A note of the project every test is about.
fn note_on<'a>(subject: &'a str, story: &'a str) -> NewNote<'a> {
    NewNote {
        story,
        subject: Some(subject),
        project: Some("p"),
        note_type: "decision",
        ..NewNote::default()
    }
}

fn install(machine: &str, given: Option<String>, key_file: Option<PathBuf>) -> Install {
    Install {
        key_file,
        given,
        person: None,
        machine: Some(machine.into()),
    }
}

impl Machine {
    /// One that signs with a fixed key, in a ledger with an empty core named
    /// acme/backend.
    fn new(name: &str, key: u8) -> Machine {
        Machine::over(ledger(), install(name, Some(seed(key)), None))
    }

    /// One that has its ledger and its key in files.
    fn on_disk(name: &str, ledger: &Path) -> Machine {
        let conn = Connection::open(ledger).unwrap();
        schema::ensure(&conn).unwrap();
        pack(&conn);
        Machine::over(conn, install(name, None, Some(file_of(ledger))))
    }

    fn over(conn: Connection, install: Install) -> Machine {
        let core = crate::cores::add(&conn, "acme/backend").unwrap();
        Machine {
            conn,
            install,
            core,
        }
    }

    fn id(&self) -> Id {
        core_id(&self.conn, self.core).unwrap().unwrap()
    }

    /// Runs `f` in a transaction, with the place this ledger writes at.
    fn try_write<T>(&self, f: impl FnOnce(&Connection, &mut Writer) -> Result<T>) -> Result<T> {
        let tx = begin(&self.conn)?;
        let mut writer = writer(&tx, &self.install, self.core)?;
        let done = f(&tx, &mut writer)?;
        tx.commit()?;
        Ok(done)
    }

    fn write<T>(&self, f: impl FnOnce(&Connection, &mut Writer) -> Result<T>) -> T {
        self.try_write(f).unwrap()
    }

    fn why_not(&self) -> String {
        let failed = self.try_write(|_, _| Ok(()));
        format!("{:#}", failed.expect_err("it can write"))
    }

    /// Signs nothing but what comes before anything else.
    fn open(&self) {
        self.write(|_, _| Ok(()));
    }

    fn save(&self, subject: &str, story: &str, refs: &[(Relation, Id)]) -> Id {
        let id = self.save_unsigned(subject, story, refs);
        self.sign(id)
    }

    /// Saves a note over the heads of its subject, and shows what it replaces
    /// as replaced.
    fn save_unsigned(&self, subject: &str, story: &str, refs: &[(Relation, Id)]) -> i64 {
        let refs: Vec<Ref> = refs
            .iter()
            .map(|(relation, to)| Ref {
                relation: *relation,
                id: self.number(*to),
            })
            .collect();
        let named = self.named();
        let new = NewNote {
            refs: &refs,
            harness: Some("codex"),
            named: Some(&named),
            session_follows: true,
            ..note_on(subject, story)
        };
        // Joining a core writes to it, and only then do notes go there.
        if crate::cores::open_to(&self.conn, &named).unwrap().is_err() {
            self.open();
        }
        let saved = save(&self.conn, &self.install, &new).unwrap();
        assert_eq!((saved.wanted, saved.unsigned), (None, None));
        crate::origin::record_session(&self.conn, saved.id, "s1").unwrap();
        saved.id
    }

    /// What `.crag/core` says where this machine works.
    fn named(&self) -> crate::cores::Named {
        crate::cores::Named {
            name: core_name(&self.conn, self.core).unwrap(),
            id: core_id(&self.conn, self.core).unwrap(),
            project: None,
            file: PathBuf::new(),
        }
    }

    /// Signs a note with the links it was saved with.
    fn sign(&self, id: i64) -> Id {
        let entered = enter(&self.conn, &self.install, Scope::Note(id), 1).unwrap();
        assert_eq!((entered.left, entered.why), (0, None), "#{id}");
        let unsigned = unsigned(&self.conn, &self.install, None).unwrap();
        assert_eq!(unsigned.cannot, []);
        self.entry(id)
    }

    /// Signs everything that waits, and says how many notes that were.
    fn enter(&self) -> usize {
        let entered = enter(&self.conn, &self.install, Scope::All, usize::MAX).unwrap();
        assert_eq!((entered.left, entered.why), (0, None));
        entered.signed
    }

    /// Signs a note behind another one, as if it had been saved before that.
    fn late(&self, subject: &str, above: Id, over: Option<Id>) -> Id {
        let note = Note {
            story: "a late note".into(),
            note_type: "decision".into(),
            subject: Some(subject.into()),
            project: Some("p".into()),
            entered: Some(Late::Moved),
            ..Note::default()
        };
        let mut parents: Vec<Id> = over.into_iter().chain([above]).collect();
        parents.sort();
        let payload = Payload::Note(note);
        self.write(|conn, writer| {
            let next = Next {
                parents,
                behind: Some(above),
                ..Next::now(&payload)
            };
            Ok(writer.write(conn, next)?.1)
        })
    }

    fn relate(&self, note: Id, relation: Relation, to: Id) -> Id {
        let [note, id] = [note, to].map(|id| self.number(id));
        let refs = [Ref { relation, id }];
        declare(&self.conn, &self.install, note, &refs).unwrap();
        let said = "SELECT e.id FROM note_refs r JOIN record_entries e ON e.n = r.entry
                     WHERE r.note_id = ?1 AND r.ref_id = ?2";
        let row = self.conn.query_row(said, [note, id], |r| r.get(0));
        Id(row.unwrap())
    }

    fn delete(&self, note: Id) -> Id {
        let id = self.number(note);
        let deleted = delete(&self.conn, &self.install, id).unwrap();
        assert_eq!(deleted.owed, None);
        let said = "SELECT d.id FROM record_entries d JOIN record_entries e ON e.n = d.about
                     WHERE e.id = ?1 AND d.kind = 5 ORDER BY d.n DESC";
        Id(self.one(said, note.0))
    }

    /// Deletes an entry that has no row here.
    fn delete_entry(&self, id: Id) {
        let deletion = Next {
            parents: vec![id],
            ..Next::now(&Payload::Deletion)
        };
        self.write(|conn, writer| writer.write(conn, deletion));
    }

    /// The number of the note an entry stands for.
    fn number(&self, id: Id) -> i64 {
        note_named(&self.conn, &id).unwrap().unwrap()
    }

    fn let_in(&self, key: [u8; 32], label: &str, role: Role) -> Id {
        let payload = Payload::Writer(LetIn::Added {
            key,
            role,
            label: label.into(),
        });
        self.write(|conn, writer| Ok(writer.write(conn, Next::now(&payload))?.1))
    }

    /// The key of this ledger, which it makes to start its personal core.
    fn own_key(&self) -> [u8; 32] {
        let tx = begin(&self.conn).unwrap();
        writer(&tx, &self.install, 1).unwrap();
        tx.commit().unwrap();
        self.one("SELECT key FROM record_writers WHERE core = ?1", 1)
    }

    /// Ends the seat an entry made, after everything of it that is here, or
    /// after `last`.
    fn remove(&self, seat: Id, last: Option<Id>) -> Id {
        self.try_remove(seat, last).unwrap()
    }

    fn try_remove(&self, seat: Id, last: Option<Id>) -> Result<Id> {
        self.try_write(|conn, writer| {
            let ends = "SELECT id FROM record_entries e
                         WHERE seat = ?1 AND state = 0 AND NOT EXISTS
                             (SELECT 1 FROM record_entries f
                               WHERE f.seat = ?1 AND substr(f.header, 83, 32) = e.id)";
            let n = number(conn, &seat)?.unwrap();
            let mut parents: Vec<Id> = match last {
                Some(last) => vec![last],
                None => conn
                    .prepare(ends)?
                    .query_map([n], |r| Ok(Id(r.get(0)?)))?
                    .collect::<rusqlite::Result<_>>()?,
            };
            if parents.is_empty() {
                parents.push(seat);
            }
            parents.sort();
            let payload = Payload::WriterRemoved(Removed { seat, epoch: 1 });
            let next = Next {
                parents,
                ..Next::now(&payload)
            };
            Ok(writer.write(conn, next)?.1)
        })
    }

    /// The same ledger on another machine: every table, and the same key.
    fn copy(&self, folder: &Folder) -> Machine {
        let path = folder.0.join(format!("copy-{}.db", next()));
        self.conn
            .execute("VACUUM INTO ?1", [path.to_string_lossy()])
            .unwrap();
        Machine {
            conn: Connection::open(path).unwrap(),
            install: install(
                self.install.machine.as_deref().unwrap(),
                self.install.given.clone(),
                None,
            ),
            core: self.core,
        }
    }

    /// Every entry, in the order of an export.
    fn entries(&self) -> Vec<Entry> {
        let mut stmt = self
            .conn
            .prepare("SELECT n FROM record_entries WHERE core = ?1 ORDER BY height, id")
            .unwrap();
        let all = stmt.query_map([self.core], |r| r.get(0)).unwrap();
        all.map(|n| entry_of(&self.conn, n.unwrap()).unwrap())
            .collect()
    }

    fn export(&self) -> String {
        let mut out = Vec::new();
        export(&self.conn, self.core, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn take(&self, entry: &Entry) -> Taken {
        let tx = begin(&self.conn).unwrap();
        let taken = accept(&tx, self.core, entry, 0).unwrap();
        tx.commit().unwrap();
        assert!(!matches!(taken, Taken::Refused(_)), "{taken:?}");
        taken
    }

    /// Takes in everything another copy of the core holds.
    fn pull(&self, from: &Machine) {
        self.name_core(from.id());
        for entry in from.entries() {
            self.take(&entry);
        }
    }

    /// Makes the empty core the one with this id, as joining it does.
    fn name_core(&self, id: Id) {
        let sql = "UPDATE cores SET id = ?2 WHERE n = ?1 AND id IS NULL";
        self.conn.execute(sql, params![self.core, id.0]).unwrap();
        assert_eq!(self.id(), id);
    }

    fn heads(&self, subject: &str) -> BTreeSet<Id> {
        let heads = crate::subject::heads(&self.conn, self.core, Some("p"), subject).unwrap();
        heads.into_iter().map(|note| self.entry(note)).collect()
    }

    /// The entry a note is signed by.
    fn entry(&self, note: i64) -> Id {
        let sql = "SELECT e.id FROM record_entries e JOIN note_origin o ON o.entry = e.n
                    WHERE o.note_id = ?1";
        Id(self.one(sql, note))
    }

    fn one<T: rusqlite::types::FromSql>(&self, sql: &str, with: impl rusqlite::ToSql) -> T {
        self.conn.query_row(sql, [with], |r| r.get(0)).unwrap()
    }

    fn status(&self, id: Id) -> String {
        let sql = "SELECT i.status FROM insights i JOIN note_origin o ON o.note_id = i.id
                     JOIN record_entries e ON e.n = o.entry WHERE e.id = ?1";
        self.one(sql, id.0)
    }

    fn state(&self, id: Id) -> State {
        state_of(self.one("SELECT state FROM record_entries WHERE id = ?1", id.0)).unwrap()
    }

    /// The keys of the core by their first characters, with what is marked.
    fn marks(&self) -> Vec<(String, Option<u32>, Option<u32>)> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, fork, elsewhere FROM record_writers WHERE core = ?1 ORDER BY w")
            .unwrap();
        let rows = stmt.query_map([self.core], |r| {
            let key: [u8; 32] = r.get(0)?;
            Ok((hex(&key[..4]), r.get(1)?, r.get(2)?))
        });
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot::of(&self.conn, self.core)
    }
}

/// What a ledger makes of a core, with every entry named by its id, so that two
/// ledgers can be compared.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    /// Each entry's state and the entry that made its seat.
    states: BTreeMap<Id, (State, Option<Id>)>,
    forks: BTreeMap<[u8; 32], (Option<Id>, Option<u32>)>,
    seats: BTreeMap<Id, (String, bool, bool)>,
    /// Each note with its status and the note that replaces it.
    notes: BTreeMap<Id, (String, Option<Id>)>,
    /// Which note says what about which, and the entry that states it.
    refs: BTreeSet<(Id, Id, String, Id)>,
    heads: BTreeMap<String, BTreeSet<Id>>,
}

impl Snapshot {
    fn of(conn: &Connection, core: i64) -> Snapshot {
        fn all<K: Ord, V>(
            conn: &Connection,
            core: i64,
            sql: &str,
            read: impl Fn(&rusqlite::Row) -> rusqlite::Result<(K, V)>,
        ) -> BTreeMap<K, V> {
            let mut stmt = conn.prepare(sql).unwrap();
            let rows = stmt.query_map([core], |r| read(r)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        }
        let id = |r: &rusqlite::Row, at| {
            Ok::<_, rusqlite::Error>(r.get::<_, Option<[u8; 32]>>(at)?.map(Id))
        };
        let sure = |r: &rusqlite::Row, at| Ok::<_, rusqlite::Error>(Id(r.get(at)?));
        let subjects = all(
            conn,
            core,
            "SELECT DISTINCT i.subject FROM insights i JOIN note_origin o ON o.note_id = i.id
              WHERE o.core = ?1 AND i.subject IS NOT NULL",
            |r| Ok((r.get::<_, String>(0)?, ())),
        );
        let heads = subjects.into_keys().map(|subject| {
            let heads = crate::subject::heads(conn, core, Some("p"), &subject).unwrap();
            let entry = |note: i64| {
                let sql = "SELECT e.id FROM record_entries e JOIN note_origin o ON o.entry = e.n
                            WHERE o.note_id = ?1";
                Id(conn.query_row(sql, [note], |r| r.get(0)).unwrap())
            };
            (subject, heads.into_iter().map(entry).collect())
        });
        let heads: BTreeMap<String, BTreeSet<Id>> = heads.collect();
        Snapshot {
            states: all(
                conn,
                core,
                "SELECT e.id, e.state, s.id FROM record_entries e
                   LEFT JOIN record_entries s ON s.n = e.seat WHERE e.core = ?1",
                |r| Ok((sure(r, 0)?, (state_of(r.get(1)?).unwrap(), id(r, 2)?))),
            ),
            forks: all(
                conn,
                core,
                "SELECT w.key, e.id, w.fork FROM record_writers w
                   LEFT JOIN record_entries e ON e.n = w.let_in WHERE w.core = ?1",
                |r| Ok((r.get(0)?, (id(r, 1)?, r.get(2)?))),
            ),
            seats: all(
                conn,
                core,
                "SELECT e.id, s.label, s.owner, s.cut FROM record_seats s
                   JOIN record_entries e ON e.n = s.n WHERE s.core = ?1",
                |r| Ok((sure(r, 0)?, (r.get(1)?, r.get(2)?, r.get(3)?))),
            ),
            notes: all(
                conn,
                core,
                "SELECT e.id, i.status, b.id FROM insights i
                   JOIN note_origin o ON o.note_id = i.id JOIN record_entries e ON e.n = o.entry
                   LEFT JOIN note_origin bo ON bo.note_id = i.superseded_by
                   LEFT JOIN record_entries b ON b.n = bo.entry
                  WHERE o.core = ?1",
                |r| Ok((sure(r, 0)?, (r.get(1)?, id(r, 2)?))),
            ),
            refs: all(
                conn,
                core,
                "SELECT a.id, b.id, r.relation, s.id FROM note_refs r
                   JOIN note_origin ao ON ao.note_id = r.note_id
                   JOIN record_entries a ON a.n = ao.entry
                   JOIN note_origin bo ON bo.note_id = r.ref_id
                   JOIN record_entries b ON b.n = bo.entry
                   JOIN record_entries s ON s.n = r.entry
                  WHERE a.core = ?1",
                |r| Ok(((sure(r, 0)?, sure(r, 1)?, r.get(2)?, sure(r, 3)?), ())),
            )
            .into_keys()
            .collect(),
            heads: heads.into_iter().filter(|(_, h)| !h.is_empty()).collect(),
        }
    }

    /// Asserts that two copies say the same, and shows only what differs.
    fn assert_is(&self, other: &Snapshot, about: impl Fn() -> String) {
        fn differ<K: Ord + std::fmt::Debug, V: PartialEq + std::fmt::Debug>(
            what: &str,
            one: &BTreeMap<K, V>,
            two: &BTreeMap<K, V>,
        ) -> String {
            let keys: BTreeSet<&K> = one.keys().chain(two.keys()).collect();
            let differ = keys.into_iter().filter(|key| one.get(key) != two.get(key));
            differ
                .map(|key| format!("{what} {key:?}: {:?} | {:?}\n", one.get(key), two.get(key)))
                .collect()
        }
        if self != other {
            let refs = |s: &Snapshot| s.refs.iter().map(|r| (r.clone(), ())).collect();
            panic!(
                "{}{}{}{}{}{}{}",
                differ("state", &self.states, &other.states),
                differ("key", &self.forks, &other.forks),
                differ("seat", &self.seats, &other.seats),
                differ("note", &self.notes, &other.notes),
                differ("ref", &refs(self), &refs(other)),
                differ("heads", &self.heads, &other.heads),
                about()
            );
        }
    }

    /// What a copy can only say once it has every word any copy still has: a
    /// deletion that stopped counting had erased some here.
    fn without_status(mut self) -> Snapshot {
        for (status, _) in self.notes.values_mut() {
            status.clear();
        }
        self
    }
}

// --- The program that checks a core without crag

/// Each subject with its heads, by the first 8 characters of their ids.
type Heads = BTreeMap<String, BTreeSet<String>>;

/// What `crag-record`'s `verify_core.py` says of an export: the entries that do
/// not count, by the first 8 characters of their ids, the keys that signed two
/// entries with one number, and the heads. `None` where it cannot run.
fn program(export: &str) -> Option<(BTreeSet<String>, BTreeMap<String, u32>, Heads)> {
    let folder = Folder::new();
    let file = folder.0.join("core.jsonl");
    std::fs::write(&file, export).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crag-record/tests/verify_core.py");
    let run = |python: &str| {
        let works = std::process::Command::new(python)
            .args(["-c", "import cryptography"])
            .output();
        if !works.is_ok_and(|out| out.status.success()) {
            return None;
        }
        let out = std::process::Command::new(python)
            .args(["-B", "-X", "utf8"])
            .args([&tests, &file])
            .output();
        Some(out.unwrap())
    };
    let Some(out) = run("python3").or_else(|| run("python")) else {
        eprintln!("skipped: verify_core.py needs Python and its cryptography package");
        return None;
    };
    let said = String::from_utf8(out.stdout).unwrap().replace('\r', "");
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut uncounted = BTreeSet::new();
    let mut forks = BTreeMap::new();
    let mut heads = Heads::new();
    for line in said.lines().skip(1) {
        if let Some((entry, _)) = line.split_once(" does not count: ") {
            uncounted.insert(entry.trim()[..8].to_string());
        } else if let Some((key, seq)) = line.split_once(" signed two entries numbered ") {
            forks.insert(key.trim().to_string(), seq.parse().unwrap());
        } else {
            let (subject, stands) = line.trim().split_once(": ").unwrap();
            let named = stands
                .replace("stands at ", "")
                .replace("open between ", "");
            let named = named.split(", ").map(String::from).collect();
            heads.insert(subject.to_string(), named);
        }
    }
    Some((uncounted, forks, heads))
}

/// Asserts that the program says of this ledger's export what the ledger does.
fn assert_the_program_agrees(m: &Machine) {
    let export = m.export();
    let Some((uncounted, forks, heads)) = program(&export) else {
        return;
    };
    let snapshot = m.snapshot();
    let states = snapshot.states.iter();
    let ours: BTreeSet<String> = states
        .filter(|(_, (state, _))| *state != State::Counts)
        .map(|(id, _)| id.short())
        .collect();
    assert_eq!(ours, uncounted, "what does not count in\n{export}");
    let twice = snapshot.forks.iter();
    let twice = twice.filter_map(|(key, (_, seq))| Some((hex(&key[..4]), (*seq)?)));
    assert_eq!(
        twice.collect::<BTreeMap<_, _>>(),
        forks,
        "the keys of\n{export}"
    );
    let short = |heads: &BTreeSet<Id>| heads.iter().map(Id::short).collect();
    let ours: Heads = snapshot
        .heads
        .iter()
        .map(|(subject, heads)| (subject.clone(), short(heads)))
        .collect();
    assert_eq!(ours, heads, "the heads of\n{export}");
}

/// A generator of numbers that gives the same ones for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % below as u64) as usize
    }

    fn shuffle<T>(&mut self, all: &mut [T]) {
        for i in (1..all.len()).rev() {
            all.swap(i, self.roll(i + 1));
        }
    }
}

// --- The order entries come in

/// Three machines that write a core of about 40 entries, in which everything
/// happens that can make a copy differ. Returns the owner's, and every entry of
/// it as it was first sent, with its words.
fn a_whole_core() -> (Machine, Vec<Entry>) {
    use Relation::{BuildsOn, See, Supersedes};
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    let bens_seat = ana.let_in(public(2), "ben", Role::Writer);
    let cleos_seat = ana.let_in(public(3), "cleo", Role::Writer);
    let key = ana.save("deploy.key", "in the vault", &[]);
    let port = ana.save("port", "8786", &[]);
    let old = ana.save("limits", "10 a minute", &[]);
    let limit = ana.save("limits", "20 a minute", &[(BuildsOn, old)]);

    let mut ben = Machine::new("desktop", 2);
    let cleo = Machine::new("tower", 3);
    ben.pull(&ana);
    cleo.pull(&ana);

    // An open subject, and one that a relation closes.
    let in_ci = ana.save("deploy.key", "in the CI variables", &[(Supersedes, key)]);
    let in_1p = ben.save("deploy.key", "in 1Password", &[(See, port)]);
    ben.save("port", "8787", &[(Supersedes, port)]);
    ana.save("port", "8788", &[]);
    let one = ana.save("region", "eu-west", &[]);
    let other = cleo.save("region", "eu-central", &[]);

    // The same key in two ledgers, each of which writes.
    let mut twin = ben.copy(&folder);
    let bens = ben.save("backup", "every night", &[]);
    twin.save("backup", "every hour", &[(See, in_1p)]);

    // Ben wrote more than Cleo, and she corrects what he said.
    ana.pull(&ben);
    ana.pull(&cleo);
    ben.pull(&ana);
    let said = ben.relate(other, BuildsOn, one);
    cleo.pull(&ben);
    assert_eq!(cleo.state(said), State::Counts);
    cleo.relate(other, Supersedes, one);
    ana.pull(&cleo);

    // Two notes, each said to replace the other.
    let left = ana.save("circle", "left", &[]);
    let right = ben.save("circle", "right", &[]);
    ana.pull(&ben);
    ben.pull(&ana);
    ana.relate(left, Supersedes, right);
    ben.relate(right, Supersedes, left);

    // A note deleted while another was written over it, one put behind another,
    // and a note that never becomes live.
    ana.pull(&ben);
    ben.pull(&ana);
    ben.delete(bens);
    let late = ana.late("deploy.key", in_ci, Some(key));
    ana.relate(late, See, limit);

    // Cleo deletes an old value. Ben hears of it, and Ana does not before she
    // removes Cleo: the deletion ends there.
    cleo.delete(old);
    ben.pull(&cleo);
    assert_eq!(ben.status(old), "deleted");
    ana.remove(cleos_seat, None);
    cleo.save("limits", "no limit", &[(Supersedes, limit)]);
    cleo.save("region", "us-east", &[]);

    // The twins meet. Each goes on with a key of its own.
    ben.pull(&twin);
    twin.pull(&ben);
    ben.install.given = Some(format!("{} {}", seed(12), seed(2)));
    ben.save("backup", "every night, and kept for a week", &[]);
    twin.install.given = Some(format!("{} {}", seed(22), seed(2)));
    twin.save("backup", "every hour, and kept for a day", &[]);

    ana.pull(&ben);
    ana.pull(&cleo);
    ana.pull(&twin);
    // The deletion that came too late erased nothing here. Those who had erased
    // the note for it get its words back when they come after the removal.
    assert_eq!(ana.status(old), "active");
    ben.pull(&ana);
    ben.pull(&ana);
    assert_eq!(ben.status(old), "active");
    // A key can be let in twice. It has the seat it was given first.
    ana.let_in(public(2), "ben again", Role::Writer);
    let bens = &ana.snapshot().forks[&public(2)];
    assert_eq!(bens.0, Some(bens_seat));
    // An entry of a key nobody let in, and two after one that never comes.
    let stranger = |key: u8, seq: u32, prev: Place| {
        let payload = Payload::Note(Note {
            story: "from nobody".into(),
            note_type: "decision".into(),
            subject: Some("deploy.key".into()),
            project: Some("p".into()),
            ..Note::default()
        });
        let draft = Draft {
            core: Some(ana.id()),
            seq,
            height: prev.height + 1,
            created_at: 0,
            prev: prev.id,
            parents: vec![],
            behind: None,
            payload: &payload,
        };
        let key = crag_crypto::ed25519::SigningKey::from_seed(&[key; 32]).unwrap();
        let (id, entry) = crag_record::sign(&draft, &key, [key.expose_seed()[0]; 32]).unwrap();
        let height = draft.height;
        (Place { height, id }, entry)
    };
    let genesis = Place {
        height: 0,
        id: ana.id(),
    };
    let (_, nobody) = stranger(98, 0, genesis);
    let (missing, _) = stranger(99, 0, genesis);
    let (second, waits) = stranger(99, 1, missing);
    let (_, waits_too) = stranger(99, 2, second);
    assert_eq!(ana.take(&nobody), Taken::New);
    assert_eq!(ana.take(&waits), Taken::Waits);
    assert_eq!(ana.take(&waits_too), Taken::Waits);

    // Cleo never heard that a note was deleted, and has its words.
    let hers = cleo.entries();
    let mut sent = ana.entries();
    for entry in sent.iter_mut().filter(|entry| entry.body.is_none()) {
        let same = hers.iter().find(|hers| hers.header == entry.header);
        *entry = same.unwrap().clone();
    }
    (ana, sent)
}

#[test]
fn the_order_entries_come_in_changes_nothing() {
    let (ana, sent) = a_whole_core();
    let whole = ana.snapshot();
    assert_the_program_agrees(&ana);
    // Everything the core was made for is in it.
    let states = |state| whole.states.values().filter(|(s, _)| *s == state).count();
    let counts = [
        State::Counts,
        State::Waits,
        State::Unadmitted,
        State::AfterRemoval,
    ];
    assert_eq!(counts.map(states), [whole.states.len() - 6, 2, 1, 3]);
    assert!(whole.states.len() >= 40, "{} entries", whole.states.len());
    let heads = |subject: &str| whole.heads[subject].len();
    let subjects = ["deploy.key", "port", "limits", "region", "backup", "circle"];
    assert_eq!(subjects.map(heads), [2, 2, 1, 1, 2, 2]);
    assert!(whole.forks.values().any(|(_, fork)| fork.is_some()));
    assert!(whole.notes.values().any(|(status, _)| status == "deleted"));

    let (held, export) = (ana.entries(), ana.export());
    let other = Machine::new("another", 7);
    other.name_core(ana.id());
    for seed in 0..200 {
        let said = || format!("seed {seed} of\n{export}");
        let mut order: Vec<&Entry> = sent.iter().collect();
        Dice(seed).shuffle(&mut order);
        // A fresh ledger each time: all of it is undone again.
        let tx = begin(&other.conn).unwrap();
        for entry in &order {
            let taken = accept(&tx, other.core, entry, 0).unwrap();
            assert!(matches!(taken, Taken::New | Taken::Waits), "{taken:?}");
        }
        let there = other.snapshot().without_status();
        there.assert_is(&whole.clone().without_status(), said);
        // One exchange, and nothing differs any more.
        for entry in &held {
            let taken = accept(&tx, other.core, entry, 0).unwrap();
            assert_eq!(taken, Taken::Known);
        }
        other.snapshot().assert_is(&whole, said);
        assert_eq!(other.export(), export, "{}", said());
        let from_there = other.entries();
        drop(tx);
        for entry in from_there {
            assert_eq!(ana.take(&entry), Taken::Known);
        }
    }
    ana.snapshot().assert_is(&whole, String::new);
    assert_eq!(ana.export(), export);
}

// --- Keys

/// A ledger in a file and its key, both copied as they are now.
fn copy_files(m: &Machine, from: &Path, to: &Path) -> Machine {
    m.conn
        .execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .unwrap();
    std::fs::copy(file_of(from), file_of(to)).unwrap();
    Machine::on_disk(m.install.machine.as_deref().unwrap(), to)
}

fn seats(m: &Machine) -> i64 {
    m.one("SELECT COUNT(*) FROM record_seats WHERE core = ?1", m.core)
}

#[test]
fn a_ledger_copied_with_its_key_hands_over_on_both_sides_and_forks_once() {
    let folder = Folder::new();
    let [here, there] = ["a.db", "b.db"].map(|name| folder.0.join(name));
    let a = Machine::on_disk("laptop", &here);
    a.save("s", "before", &[]);
    let b = copy_files(&a, &here, &there);
    let [one, two] = [a.save("s", "from a", &[]), b.save("s", "from b", &[])];
    a.pull(&b);
    b.pull(&a);
    for m in [&a, &b] {
        assert_eq!(m.heads("s"), [one, two].into());
        // The first entry, who it is, and the first note came before.
        assert!(matches!(m.marks()[..], [(_, Some(3), Some(3))]));
    }

    // Whoever writes next does it with a new key, in the seat it had.
    a.save("t", "from a", &[]);
    b.save("t", "from b", &[]);
    for round in ["once", "again", "and again"] {
        a.pull(&b);
        b.pull(&a);
        assert_eq!(a.export(), b.export(), "{round}");
        for m in [&a, &b] {
            let marks = m.marks();
            assert_eq!(marks.len(), 3, "{round}: {marks:?}");
            let twice: Vec<_> = marks.iter().filter(|mark| mark.1.is_some()).collect();
            assert_eq!(twice, [&marks[0]], "{round}");
            // Both handed over in entry 4. The first number counts.
            assert_eq!((marks[0].1, marks[0].2), (Some(3), Some(3)), "{round}");
            assert_eq!(seats(m), 1);
        }
        a.save("t", "a goes on", &[]);
        b.save("t", "b goes on", &[]);
    }
    let keys = [here, there].map(|ledger| std::fs::read_to_string(file_of(&ledger)).unwrap());
    let lines = keys.each_ref().map(|text| text.lines().collect::<Vec<_>>());
    assert_eq!([lines[0].len(), lines[1].len()], [3, 3], "a new key each");
    assert_eq!(lines[0][2], lines[1][2], "above the old one");
    assert_ne!(lines[0][1], lines[1][1]);
    assert_the_program_agrees(&a);
}

#[test]
fn a_restored_ledger_that_pulls_first_makes_no_fork() {
    let folder = Folder::new();
    let [here, there] = ["a.db", "restored.db"].map(|name| folder.0.join(name));
    let lost = Machine::on_disk("laptop", &here);
    lost.save("s", "in the backup", &[]);
    let restored = copy_files(&lost, &here, &there);
    let mut last = lost.save("s", "after the backup", &[]);
    last = lost.save("s", "the last one", &[(Relation::BuildsOn, last)]);
    // What it wrote is still with someone else.
    let member = Machine::new("desktop", 2);
    member.pull(&lost);

    restored.pull(&member);
    assert_eq!(restored.heads("s"), [last].into());
    assert!(matches!(restored.marks()[..], [(_, None, Some(3))]));
    let next = restored.save("s", "it goes on", &[]);
    assert_eq!(restored.heads("s"), [next].into());
    let marks = restored.marks();
    assert!(matches!(marks[..], [(_, None, Some(3)), (_, None, None)]));

    // For everyone else it is a key like any other.
    member.pull(&restored);
    let marks = member.marks();
    assert!(matches!(marks[..], [(_, None, None), (_, None, None)]));
    assert_eq!(member.heads("s"), [next].into());
    assert_the_program_agrees(&member);
}

/// The backup was made after the key was let in and before it wrote anything,
/// so nothing in the ledger says that the entries are its own.
#[test]
fn a_ledger_restored_from_before_its_first_entry_knows_its_key() {
    let folder = Folder::new();
    let [here, there] = ["a.db", "restored.db"].map(|name| folder.0.join(name));
    let owner = Machine::new("laptop", 1);
    let lost = Machine::on_disk("desktop", &here);
    owner.let_in(lost.own_key(), "desktop", Role::Writer);
    lost.pull(&owner);
    let restored = copy_files(&lost, &here, &there);
    let first = lost.save("s", "the first", &[]);
    owner.pull(&lost);

    restored.pull(&owner);
    let next = restored.save("s", "it goes on", &[]);
    assert_eq!(restored.heads("s"), [next].into());
    assert_eq!(restored.status(first), "active");
    owner.pull(&restored);
    assert!(owner.marks().iter().all(|(_, fork, _)| fork.is_none()));
    assert_eq!(owner.marks().len(), 3);
    assert_eq!(owner.state(next), State::Counts);
}

/// A key that handed its seat over somewhere else ends there, but not here.
#[test]
fn a_ledger_goes_on_from_its_last_entry_that_can_be_followed() {
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    ana.save("s", "before", &[]);
    let mut twin = ana.copy(&folder);
    twin.install.given = Some(format!("{} {}", seed(2), seed(1)));
    twin.save("s", "by the next key", &[]);
    let mut back = ana.copy(&folder);
    back.pull(&twin);
    assert!(back.why_not().contains("put a new seed in front"));
    back.install.given = Some(format!("{} {}", seed(3), seed(1)));
    let next = back.save("s", "by another", &[]);
    assert_eq!(back.state(next), State::Counts);
    twin.pull(&back);
    assert_eq!(twin.heads("s"), [next].into());
    // The key it signs with now was not used twice.
    twin.save("s", "and on", &[]);
    assert_eq!(twin.marks().len(), 3);
}

/// Says that a key was used somewhere else, so that the next write is with
/// another one.
fn spoil(m: &Machine) {
    let sql = "UPDATE record_writers SET elsewhere = 0 WHERE core = ?1";
    m.conn.execute(sql, [m.core]).unwrap();
}

#[test]
fn a_ledger_restored_from_before_its_first_entry_goes_on_before_the_hand_over() {
    let folder = Folder::new();
    let [here, there] = ["a.db", "restored.db"].map(|name| folder.0.join(name));
    let owner = Machine::new("laptop", 1);
    let lost = Machine::on_disk("desktop", &here);
    owner.let_in(lost.own_key(), "desktop", Role::Writer);
    lost.pull(&owner);
    let restored = copy_files(&lost, &here, &there);
    lost.save("s", "the first", &[]);
    spoil(&lost);
    let last = lost.save("s", "by the next key, which the backup has not", &[]);
    restored.pull(&lost);
    let next = restored.save("s", "it goes on", &[]);
    owner.pull(&restored);
    assert_eq!(owner.heads("s"), [next].into());
    assert_eq!(owner.state(last), State::Counts);
    assert_eq!(seats(&owner), 2);
}

/// The key file is older than the ledger: the key it has gave its seat away.
#[test]
fn a_key_that_handed_its_seat_over_is_as_good_as_lost() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    m.save("s", "a note", &[]);
    let old = std::fs::read_to_string(file_of(&ledger)).unwrap();
    spoil(&m);
    m.save("s", "with the next key", &[]);
    std::fs::write(file_of(&ledger), old).unwrap();
    m.open();
    assert_eq!(started_again(&m.conn).unwrap(), ["acme/backend"]);
}

#[test]
fn two_ledgers_in_one_folder_have_two_keys_and_never_fork() {
    let folder = Folder::new();
    let [a, b] = ["a.db", "b.db"].map(|name| Machine::on_disk("laptop", &folder.0.join(name)));
    a.let_in(b.own_key(), "the other one", Role::Writer);
    for round in 0..3 {
        a.save("s", &format!("a {round}"), &[]);
        if round > 0 {
            b.save("s", &format!("b {round}"), &[]);
        }
        b.pull(&a);
        a.pull(&b);
    }
    let marks = a.marks();
    assert_eq!(marks.len(), 2);
    assert_ne!(marks[0].0, marks[1].0);
    for m in [&a, &b] {
        let twice = |mark: &(String, Option<u32>, Option<u32>)| mark.1.or(mark.2).is_some();
        assert!(!m.marks().iter().any(twice));
    }
    let mut files: Vec<String> = std::fs::read_dir(&folder.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["a.db", "a.db.key", "b.db", "b.db.key"]);
}

#[test]
fn two_processes_that_need_a_key_at_once_make_one() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    Machine::on_disk("laptop", &ledger);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                let conn = Connection::open(&ledger).unwrap();
                conn.busy_timeout(std::time::Duration::from_secs(30))
                    .unwrap();
                let m = Machine::over(conn, install("laptop", None, Some(file_of(&ledger))));
                m.save("s", "a note", &[]);
            });
        }
    });
    let m = Machine::on_disk("laptop", &ledger);
    assert_eq!(m.marks().len(), 1);
    assert!(m.marks()[0].1.is_none());
    let key = std::fs::read_to_string(file_of(&ledger)).unwrap();
    assert_eq!(key.lines().count(), 2, "{key}");
}

/// Every note by its number, with its words and what it is shown as.
fn by_number(m: &Machine) -> Vec<Vec<rusqlite::types::Value>> {
    let sql = "SELECT id, content, subject, project, status, superseded_by, superseded_at,
                      created_at, updated_at FROM insights ORDER BY id";
    let mut stmt = m.conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| (0..9).map(|at| r.get(at)).collect());
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// What each note says about which, without the entries that state it.
fn said(m: &Machine) -> Vec<(i64, i64, String)> {
    let sql = "SELECT note_id, ref_id, relation FROM note_refs ORDER BY 1, 2";
    let mut stmt = m.conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn heads_by_number(m: &Machine, subject: &str) -> Vec<i64> {
    crate::subject::heads(&m.conn, m.core, Some("p"), subject).unwrap()
}

#[test]
fn a_ledger_without_its_key_starts_its_own_core_again_and_changes_no_note() {
    use Relation::{See, Supersedes};
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    m.save("s", "the first", &[]);
    let gone = m.save("s", "a password", &[]);
    let gone_too = m.save("s", "another one", &[]);
    let third = m.save("s", "the third", &[]);
    let old = m.save("t", "the old value", &[]);
    let new = m.save("t", "the new value", &[(Supersedes, old)]);
    m.relate(third, See, new);
    m.delete(gone);
    m.delete(gone_too);
    let moved = m.late("u", third, None);
    let export = m.export();
    let core = m.id();
    let (notes, refs) = (by_number(&m), said(&m));
    let heads = ["s", "t", "u"].map(|subject| heads_by_number(&m, subject));
    assert_eq!(heads.each_ref().map(Vec::len), [1, 1, 1]);

    std::fs::remove_file(file_of(&ledger)).unwrap();
    m.open();
    assert_eq!(started_again(&m.conn).unwrap(), ["acme/backend"]);
    m.open();
    assert!(
        started_again(&m.conn).unwrap().is_empty(),
        "it is told once"
    );
    assert_ne!(m.id(), core);
    assert_eq!(by_number(&m), notes);
    assert_eq!(said(&m), refs);
    let signed = "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL AND note_id > ?1";
    assert_eq!(m.one::<i64>(signed, 0), 0);

    // Each is held over what it was written over, past the ones whose words
    // are gone. The place of a note that was moved here is not held.
    let held = "SELECT note_id, held, harness, session_id FROM note_origin ORDER BY note_id";
    type Held = (i64, Option<String>, Option<String>, Option<String>);
    let held: Vec<Held> = m
        .conn
        .prepare(held)
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let was = |id, over: &str| {
        let [codex, s1] = ["codex", "s1"].map(|name| Some(name.to_string()));
        (id, Some(over.to_string()), codex, s1)
    };
    assert_eq!(
        held,
        [
            was(1, "[]"),
            was(4, "[1]"),
            was(5, "[]"),
            was(6, "[5]"),
            (7, None, None, None),
        ]
    );

    // Signed again, every subject has the head it had.
    let now = || ["s", "t", "u"].map(|subject| heads_by_number(&m, subject));
    assert_eq!(now(), heads);
    assert_eq!(m.enter(), 5);
    assert_eq!(by_number(&m), notes);
    assert_eq!(said(&m), refs);
    assert_eq!(now(), heads);
    assert!(!m.export().contains("a password"));
    assert_the_program_agrees(&m);

    // What was exported before is still a core that verifies.
    let elsewhere = Machine::new("elsewhere", 9);
    elsewhere.name_core(core);
    for line in export.lines().skip(1) {
        elsewhere.take(&line::read(line.as_bytes()).unwrap());
    }
    assert_eq!(elsewhere.export(), export);
    assert_eq!(elsewhere.state(moved), State::Counts);
}

#[test]
fn a_core_somebody_else_can_have_is_never_started_again() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let why = "this ledger may not write to acme/backend: its key is not in it. \
               Ask an owner for an invite and join again";

    // One that was let in here, and one that was shared before anybody came.
    for shared in [false, true] {
        let m = Machine::on_disk("laptop", &ledger);
        m.save("s", "a note", &[]);
        let personal = Machine {
            core: 1,
            ..Machine::on_disk("laptop", &ledger)
        };
        personal.save("s", "a note of my own", &[]);
        if shared {
            m.conn.execute("UPDATE cores SET shared = 1", []).unwrap();
        } else {
            m.let_in(public(2), "ben", Role::Writer);
        }
        let (before, own) = (m.snapshot(), personal.id());

        std::fs::remove_file(file_of(&ledger)).unwrap();
        assert_eq!(m.why_not(), why);
        m.snapshot().assert_is(&before, String::new);
        if shared {
            assert!(personal.why_not().contains("write to personal"));
        } else {
            personal.open();
            assert_ne!(personal.id(), own, "nobody else has this one");
            assert_eq!(m.why_not(), why, "and the new key is not in the other");
        }
        m.snapshot().assert_is(&before, String::new);
        // It is still read.
        assert_eq!(m.heads("s").len(), 1);
        drop((m, personal));
        for file in std::fs::read_dir(&folder.0).unwrap() {
            std::fs::remove_file(file.unwrap().path()).unwrap();
        }
    }

    // One that came in a file, whoever made it.
    let ana = Machine::new("laptop", 1);
    ana.save("s", "a note", &[]);
    let reader = Machine::new("desktop", 2);
    reader.pull(&ana);
    assert_eq!(reader.why_not(), why);
    assert_eq!(reader.export(), ana.export());
}

#[test]
fn a_ledger_that_signs_with_the_variable_signs_nothing_without_it() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let mut m = Machine::on_disk("runner", &ledger);
    m.install.given = Some(seed(5));
    m.save("s", "from a container", &[]);
    assert!(!file_of(&ledger).exists());
    let before = m.snapshot();

    let missing = "this ledger signs with CRAG_WRITER_KEY, which is not set here";
    m.install.given = None;
    assert_eq!(m.why_not(), missing);
    assert!(m.install.seen(&m.conn).unwrap_err().to_string() == missing);
    assert!(!file_of(&ledger).exists());
    m.snapshot().assert_is(&before, String::new);
    // Nor in the core it has not written to yet.
    let personal = Machine {
        core: 1,
        ..Machine::on_disk("runner", &ledger)
    };
    assert_eq!(personal.why_not(), missing);

    // A new seed before the old one takes its place, also when it has nothing
    // to say yet and stops there.
    m.install.machine = None;
    m.install.given = Some(format!("{} {}", seed(6), seed(5)));
    m.open();
    m.install.given = None;
    assert_eq!(m.why_not(), missing);
    m.install.given = Some(seed(6));
    m.save("s", "with the new one", &[]);
    assert_eq!(m.marks().len(), 2);
    assert_eq!(m.heads("s").len(), 1);
    assert_eq!(
        m.id(),
        *before.states.keys().find(|id| **id == m.id()).unwrap()
    );

    // The keys in a file come after it, so a ledger can change over.
    let other = Machine::on_disk("laptop", &folder.0.join("b.db"));
    other.save("s", "with a file", &[]);
    let core = other.id();
    let mut over = Machine::on_disk("laptop", &folder.0.join("b.db"));
    over.install.given = Some(seed(7));
    // The new key has the seat and has signed nothing.
    over.install.machine = None;
    over.open();
    assert_eq!(other.why_not(), missing);
    over.save("s", "with the variable", &[]);
    assert_eq!((over.id(), over.marks().len()), (core, 2));
    assert_eq!(other.why_not(), missing);
}

#[test]
fn a_ledger_that_can_have_no_key_says_why_and_stays_usable() {
    let mut m = Machine::over(ledger(), install("laptop", None, None));
    assert!(m.why_not().contains("name a ledger with --db or CRAG_DB"));
    assert_eq!(core_id(&m.conn, m.core).unwrap(), None);
    let id = m.save_unsigned("s", "a note", &[]);
    assert_eq!(heads_by_number(&m, "s"), [id]);
    let status = "SELECT status FROM insights WHERE id = ?1";
    assert_eq!(m.one::<String>(status, id), "active");

    // A folder that cannot be written to, and a file that is no key.
    let folder = Folder::new();
    let file = folder.0.join("a.db.key");
    m.install.key_file = Some(file.join("not a folder").join("a.db.key"));
    std::fs::write(&file, "something else\n").unwrap();
    assert!(m.why_not().contains("no key can be made") || m.why_not().contains("cannot be read"));
    m.install.key_file = Some(file.clone());
    let why = m.why_not();
    assert!(
        why.contains("a.db.key cannot be read: line 1 is not a key"),
        "{why}"
    );
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, "something else\n", "it is never replaced");

    // The note is signed as soon as there is one.
    m.install.key_file = None;
    m.install.given = Some(seed(1));
    let signed = m.sign(id);
    assert_eq!(m.heads("s"), [signed].into());
}

#[test]
fn a_removed_ledger_is_told_so_and_writes_nothing() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ben.save("s", "a note", &[]);
    ana.pull(&ben);
    ana.remove(seat, None);
    ben.pull(&ana);
    let before = ben.export();
    let why = "this machine was removed from acme/backend: what it saves there would not count";
    assert_eq!(ben.why_not(), why);
    // A new key would be in the same seat.
    let mut ben = ben;
    ben.install.given = Some(format!("{} {}", seed(3), seed(2)));
    assert_eq!(ben.why_not(), why);
    assert_eq!(ben.export(), before);

    // One that was removed before it wrote anything.
    let seat = ana.let_in(public(4), "cleo", Role::Writer);
    ana.remove(seat, None);
    let cleo = Machine::new("tower", 4);
    cleo.pull(&ana);
    assert_eq!(cleo.why_not(), why);
}

#[test]
fn a_key_says_who_it_is_once_and_again_when_that_changes() {
    let mut m = Machine::new("laptop", 1);
    let said = |m: &Machine| -> Vec<String> {
        let entries = m.entries();
        let kind = Kind::Identity as u8;
        let identities = entries.iter().filter(|entry| entry.header[1] == kind);
        let words = |body: &Option<Body>| {
            let payload = body.as_ref().map(|body| body.payload.clone());
            String::from_utf8(payload.unwrap_or_default()).unwrap()
        };
        identities.map(|entry| words(&entry.body)).collect()
    };
    m.save("s", "one", &[]);
    m.save("s", "two", &[]);
    assert_eq!(said(&m), [r#"{"chain":[["machine","laptop"]]}"#]);
    m.install.person = Some("ana".into());
    m.save("s", "three", &[]);
    m.save("s", "four", &[]);
    let both = r#"{"chain":[["person","ana"],["machine","laptop"]]}"#;
    assert_eq!(said(&m)[1..], [both]);

    // Nobody asked for an erased one to come back.
    let find = "SELECT MAX(n) FROM record_entries WHERE kind = ?1";
    let n: i64 = m.one(find, Kind::Identity as u8);
    m.write(|conn, writer| {
        let next = Next {
            parents: vec![header_id(conn, n)],
            ..Next::now(&Payload::Deletion)
        };
        writer.write(conn, next)
    });
    m.save("s", "five", &[]);
    assert_eq!(said(&m).len(), 2);
    assert_eq!(said(&m)[1], "");

    // It is found without reading what the key signed since.
    let plan: String = m
        .conn
        .query_row(
            "EXPLAIN QUERY PLAN SELECT payload FROM record_entries
              WHERE writer = (SELECT w FROM record_writers WHERE core = 2 AND key = x'')
                AND kind = 6 ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("record_entries_identity"), "{plan}");
}

// --- Words

#[test]
fn the_words_of_a_signed_note_are_the_ones_signed_or_an_error() {
    let m = Machine::new("laptop", 1);
    let story = "Line one\n\"two\"\u{0}\u{7f}\u{2028} \u{1f600} e\u{301} \u{e9}";
    let id = m.save_unsigned("deploy.key", story, &[]);
    m.conn
        .execute(
            "UPDATE insights SET headline = '', tags = 'a, b' WHERE id = ?1",
            [id],
        )
        .unwrap();
    // As an entry of someone else, so that every column is in the payload.
    let words = Payload::Note(Note {
        story: story.into(),
        note_type: "decision".into(),
        headline: Some(String::new()),
        subject: Some("deploy.key".into()),
        project: Some("p".into()),
        tags: Some("a, b".into()),
        ..Note::default()
    });
    let entry = m.write(|conn, writer| Ok(writer.write(conn, Next::now(&words))?.1));
    let n = number(&m.conn, &entry).unwrap().unwrap();
    let whole = json::encode(&words.to_object()).unwrap();
    assert_eq!(payload_of(&m.conn, n).unwrap(), Some(whole.clone()));
    let kept: Vec<u8> = m.one("SELECT payload FROM record_entries WHERE n = ?1", n);
    assert_eq!(kept, b"{}", "nothing is stored twice");

    let note = note_of(&m.conn, n).unwrap().unwrap();
    let columns = ["content", "headline", "subject", "tags", "type", "project"];
    for column in columns {
        let change = format!("UPDATE insights SET {column} = 'other' WHERE id = ?1");
        let refused = m.conn.execute(&change, [note]).unwrap_err().to_string();
        assert!(
            refused.contains("a signed note is never edited"),
            "{refused}"
        );
    }
    assert_eq!(payload_of(&m.conn, n).unwrap(), Some(whole.clone()));

    // Whoever gets around that is found out.
    m.conn
        .execute_batch("DROP TRIGGER signed_note_unchanged; DROP TRIGGER signed_note_kept;")
        .unwrap();
    let why = format!("the words of #{note} in this ledger are not the ones signed");
    let says = |m: &Machine| payload_of(&m.conn, n).unwrap_err().to_string();
    let read = |column: &str| -> rusqlite::types::Value {
        m.one(
            &format!("SELECT {column} FROM insights WHERE id = ?1"),
            note,
        )
    };
    for column in columns {
        let was = read(column);
        for to in ["'other'", "NULL", "x'ff'", "CAST(x'ff' AS TEXT)"] {
            if to == "NULL" && matches!(column, "content" | "type") {
                continue;
            }
            let change = format!("UPDATE insights SET {column} = {to} WHERE id = ?1");
            m.conn.execute(&change, [note]).unwrap();
            assert_eq!(says(&m), why, "{column} = {to}");
            assert!(entry_of(&m.conn, n).is_err());
        }
        let back = format!("UPDATE insights SET {column} = ?2 WHERE id = ?1");
        m.conn.execute(&back, params![note, was]).unwrap();
        assert_eq!(payload_of(&m.conn, n).unwrap(), Some(whole.clone()));
    }
    let sql = "UPDATE record_entries SET payload = CAST('{\"later\":1}' AS BLOB) WHERE n = ?1";
    m.conn.execute(sql, [n]).unwrap();
    assert_eq!(says(&m), why);
    m.conn
        .execute("DELETE FROM insights WHERE id = ?1", [note])
        .unwrap();
    assert_eq!(says(&m), why);
}

#[test]
fn nothing_is_signed_for_a_note_that_says_something_else() {
    let m = Machine::new("laptop", 1);
    m.open();
    let id = m.save_unsigned("s", "a note", &[]);
    let before = m.export();
    for (story, subject) in [("another", Some("s")), ("a note", None)] {
        let words = Payload::Note(Note {
            story: story.into(),
            note_type: "decision".into(),
            subject: subject.map(Into::into),
            project: Some("p".into()),
            ..Note::default()
        });
        let signed = m.try_write(|conn, writer| {
            let note = Some(id);
            writer.write(
                conn,
                Next {
                    note,
                    ..Next::now(&words)
                },
            )
        });
        let why = signed.unwrap_err().to_string();
        assert_eq!(
            why,
            format!("the words signed for #{id} are not the ones it has")
        );
        assert_eq!(m.export(), before);
    }
    let signed = m.sign(id);
    assert_eq!(m.heads("s"), [signed].into());
}

/// A note as another copy has it, before or after it lost its words.
fn without_words(entry: &Entry) -> Entry {
    Entry {
        body: None,
        ..entry.clone()
    }
}

fn find(m: &Machine, id: Id) -> Entry {
    let n = number(&m.conn, &id).unwrap().unwrap();
    entry_of(&m.conn, n).unwrap()
}

#[test]
fn an_entry_that_fails_alone_is_refused_and_leaves_nothing() {
    let ana = Machine::new("laptop", 1);
    let id = ana.save("s", "a note", &[]);
    let other = Machine::new("other", 2);
    other.open();
    let reader = Machine::new("reader", 3);
    reader.pull(&ana);
    let before = reader.export();

    let good = find(&ana, id);
    let mut signature = good.clone();
    signature.signature[40] ^= 1;
    let mut words = good.clone();
    words.body.as_mut().unwrap().payload[12] ^= 1;
    let genesis = other.entries().swap_remove(0);
    for (entry, why) in [
        (&signature, "the signature does not verify"),
        (&words, "the words are not the ones signed"),
        (&genesis, "an entry of another core"),
        (&without_words(&ana.entries()[0]), "its words are missing"),
    ] {
        let tx = begin(&reader.conn).unwrap();
        let taken = accept(&tx, reader.core, entry, 1).unwrap();
        tx.commit().unwrap();
        assert_eq!(taken, Taken::Refused(why.into()));
        assert_eq!(reader.export(), before);
    }
    let tx = begin(&reader.conn).unwrap();
    assert!(
        accept(&tx, 1, &good, 0).is_err(),
        "personal has no entry yet"
    );
}

#[test]
fn an_entry_that_comes_again_adds_only_what_was_missing() {
    let ana = Machine::new("laptop", 1);
    let id = ana.save("s", "a note", &[]);
    let entry = find(&ana, id);
    let on_server =
        |m: &Machine| -> i64 { m.one("SELECT on_server FROM record_entries WHERE id = ?1", id.0) };
    let take = |m: &Machine, entry: &Entry, on_server: u8| {
        let tx = begin(&m.conn).unwrap();
        let taken = accept(&tx, m.core, entry, on_server).unwrap();
        tx.commit().unwrap();
        taken
    };
    assert_eq!(on_server(&ana), 0);
    // What is known of the server's copy. One without words says nothing about
    // another one that has them.
    for (said, then) in [(2, 2), (0, 2), (1, 1), (2, 1), (3, 3), (1, 1)] {
        assert_eq!(take(&ana, &entry, said), Taken::Known);
        assert_eq!(on_server(&ana), then, "after {said}");
    }
    // Of two signatures the smaller is kept. A second valid one takes a signer
    // that breaks the rules, so the one here is only put in its place.
    let set = "UPDATE record_entries SET signature = ?2 WHERE id = ?1";
    for (stored, then) in [([0xff_u8; 64], entry.signature), ([0; 64], [0; 64])] {
        ana.conn.execute(set, params![id.0, stored]).unwrap();
        take(&ana, &entry, 0);
        assert_eq!(find(&ana, id).signature, then);
    }
}

#[test]
fn a_note_that_came_without_words_gets_them_later() {
    use Relation::Supersedes;
    let ana = Machine::new("laptop", 1);
    let old = ana.save("s", "the old value", &[]);
    let new = ana.save("s", "the new value", &[(Supersedes, old)]);
    let other = ana.save("t", "something else", &[]);
    ana.relate(new, Supersedes, other);
    let whole = ana.snapshot();

    let reader = Machine::new("reader", 2);
    reader.name_core(ana.id());
    for entry in ana.entries() {
        let kind = entry.header[1];
        reader.take(&if kind == Kind::Note as u8 {
            without_words(&entry)
        } else {
            entry
        });
    }
    let shown = reader.snapshot();
    assert_eq!(shown.states, whole.states);
    assert!(shown.notes.values().all(|(status, _)| status == "deleted"));
    assert!(shown.heads.is_empty());
    // They come one at a time, and what is said about a note without words has
    // effect all the same.
    reader.take(&find(&ana, other));
    assert_eq!(reader.snapshot().notes[&other].1, Some(new));
    reader.take(&find(&ana, old));
    assert_eq!(reader.status(old), "active");
    reader.take(&find(&ana, new));
    reader.snapshot().assert_is(&whole, String::new);
    assert_eq!(reader.export(), ana.export());
    let saved = "SELECT i.created_at FROM insights i JOIN note_origin o ON o.note_id = i.id
                   JOIN record_entries e ON e.n = o.entry WHERE e.id = ?1";
    let [here, there] = [&reader, &ana].map(|m| m.one::<String>(saved, old.0));
    assert_eq!(here, there);
}

#[test]
fn a_note_that_waits_gets_its_words_too() {
    let ana = Machine::new("laptop", 1);
    let first = ana.save("s", "the first", &[]);
    let second = ana.save("s", "the second", &[]);
    let reader = Machine::new("reader", 2);
    reader.name_core(ana.id());
    let entry = find(&ana, second);
    assert_eq!(reader.take(&without_words(&entry)), Taken::Waits);
    assert_eq!(reader.status(second), "waiting");
    assert_eq!(reader.take(&entry), Taken::Known);
    assert_eq!(reader.status(second), "waiting");
    assert_eq!(find(&reader, second), entry);
    reader.pull(&ana);
    assert_eq!(reader.status(first), "active");
    reader.snapshot().assert_is(&ana.snapshot(), String::new);
}

/// Signs an entry that [`crag_record::sign`] would refuse to make.
fn by_hand(header: Header, payload: &[u8], by: u8) -> (Id, Entry) {
    const PAYLOAD: crag_crypto::Domain = crag_crypto::Domain::new("crag-record/payload/v2");
    const SIGNATURE: crag_crypto::Domain = crag_crypto::Domain::new("crag-record/signature/v2");
    let body = Body {
        blinder: [3; 32],
        payload: payload.to_vec(),
    };
    let header = Header {
        writer: public(by),
        commitment: crag_crypto::sha256(PAYLOAD.over(&[&body.blinder, &body.payload])),
        ..header
    };
    let header = header.to_bytes();
    let id = crag_record::id_of(&header);
    let key = crag_crypto::ed25519::SigningKey::from_seed(&[by; 32]).unwrap();
    let entry = Entry {
        signature: key.sign(SIGNATURE.over(&[&id.0])),
        header,
        body: Some(body),
    };
    (id, entry)
}

/// A note of a later version, which this one does not understand, written after
/// `last` by the same key.
fn strange(m: &Machine, last: Id, by: u8) -> (Id, Entry) {
    let tip = Header::from_bytes(&find(m, last).header).unwrap();
    let header = Header {
        seq: tip.seq + 1,
        height: tip.height + 1,
        prev: last,
        parents: vec![last],
        ..tip
    };
    by_hand(header, br#"{"story":7}"#, by)
}

/// Rule 1 looks at the first entry alone. One that names others is not waiting
/// for them: nobody was let into that core, and nobody ever will be.
#[test]
fn a_core_whose_first_entry_names_others_lets_nobody_in() {
    let first = Header {
        kind: Kind::Genesis as u8,
        core: Id::NONE,
        writer: [0; 32],
        seq: 0,
        height: 0,
        created_at: 0,
        prev: Id::NONE,
        commitment: [0; 32],
        behind: 0,
        parents: vec![Id([7; 32])],
    };
    let next = Header {
        kind: Kind::Note as u8,
        seq: 1,
        height: 1,
        parents: vec![],
        ..first.clone()
    };
    let (core, first) = by_hand(first, br#"{"label":"ana","name":"acme"}"#, 1);
    let prev = core;
    let note = br#"{"story":"a note","type":"decision"}"#;
    let (next, note) = by_hand(Header { core, prev, ..next }, note, 1);
    let m = Machine::new("reader", 1);
    m.name_core(core);
    assert_eq!(m.take(&first), Taken::New);
    assert_eq!(m.take(&note), Taken::New);
    assert_eq!(m.state(core), State::Unadmitted);
    assert_eq!(m.state(next), State::Unadmitted);
    assert_eq!(m.status(next), "refused");
    assert!(m.snapshot().seats.is_empty());
    assert!(m.why_not().contains("its key is not in it"));
}

/// Their words are kept, whether they come with the entry or after it.
#[test]
fn words_that_are_not_understood_are_kept_and_not_shown() {
    let ana = Machine::new("laptop", 1);
    let old = ana.save("s", "a note", &[]);
    let (strange, entry) = strange(&ana, old, 1);
    let tip = Header::from_bytes(&entry.header).unwrap();
    let key = crag_crypto::ed25519::SigningKey::from_seed(&[1; 32]).unwrap();
    // And one that says it replaces a note, which has effect until its words
    // turn out to say nothing.
    let replaces = Payload::Relation(Rel::Replaces);
    let draft = Draft {
        core: Some(ana.id()),
        seq: tip.seq + 1,
        height: tip.height + 1,
        created_at: 0,
        prev: strange,
        parents: vec![strange, old],
        behind: None,
        payload: &replaces,
    };
    let (said, relation) = crag_record::sign(&draft, &key, [4; 32]).unwrap();

    let rows = "SELECT COUNT(*) FROM note_origin WHERE core = ?1";
    let [at_once, later] = [Machine::new("one", 2), Machine::new("two", 3)];
    for m in [&at_once, &later] {
        m.pull(&ana);
    }
    assert_eq!(at_once.take(&entry), Taken::New);
    assert_eq!(later.take(&without_words(&entry)), Taken::New);
    assert_eq!(later.state(strange), State::Counts, "nobody can tell yet");
    assert_eq!(later.one::<i64>(rows, later.core), 2);
    for m in [&at_once, &later] {
        assert_eq!(m.take(&relation), Taken::New);
    }
    assert_eq!(later.snapshot().notes[&old].1, Some(strange));
    assert_eq!(later.take(&entry), Taken::Known);
    for m in [&at_once, &later] {
        assert_eq!(m.state(strange), State::NotUnderstood);
        assert_eq!(m.state(said), State::Counts);
        assert_eq!(m.one::<i64>(rows, m.core), 1);
        assert_eq!(m.heads("s"), [old].into());
        assert_eq!(find(m, strange), entry);
    }
    later.snapshot().assert_is(&at_once.snapshot(), String::new);
    assert_eq!(later.export(), at_once.export());
}

/// Without its words nobody can tell that a note is not understood. It is then
/// worth what the removal of its writer leaves it.
#[test]
fn a_strange_note_that_loses_its_words_counts_as_far_as_its_writer_does() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    let first = ben.save("s", "a note", &[]);
    let (kept, entry) = strange(&ben, first, 2);
    ben.take(&entry);
    let (cut, entry) = strange(&ben, kept, 2);
    ben.take(&entry);
    ana.pull(&ben);
    ana.remove(seat, Some(kept));
    for (id, state) in [(kept, State::Counts), (cut, State::AfterRemoval)] {
        assert_eq!(ana.state(id), State::NotUnderstood);
        ana.delete_entry(id);
        assert_eq!(ana.state(id), state);
    }
    assert_eq!(ana.heads("s"), [first].into());
    assert_the_program_agrees(&ana);
}

// --- Removals and deletions

/// Two copies that hold the same entries and the same words say the same, also
/// of a note nobody understood: one had its words and erased them, the other
/// never got them. What is said of such a note then has effect in both.
#[test]
fn a_note_that_was_not_understood_is_like_any_other_once_its_words_are_gone() {
    // With a relation the other way as well, neither note is replaced.
    for in_a_circle in [false, true] {
        let ana = Machine::new("laptop", 1);
        let bens = ana.let_in(public(2), "ben", Role::Writer);
        let cleos = ana.let_in(public(3), "cleo", Role::Writer);
        let target = ana.save("deploy.key", "in the vault", &[]);
        let made = Header::from_bytes(&find(&ana, cleos).header).unwrap();
        let header = Header {
            kind: Kind::Note as u8,
            core: ana.id(),
            seq: 0,
            height: made.height + 1,
            prev: cleos,
            parents: vec![],
            ..made
        };
        let words = br#"{"chain":[["a","b","c"]],"story":"odd","type":"decision"}"#;
        let (odd, strange) = by_hand(header, words, 3);
        ana.take(&strange);
        assert_eq!(ana.state(odd), State::NotUnderstood);
        let replaces = Payload::Relation(Rel::Replaces);
        let relate = |note: Id, to: Id| {
            let parents = vec![note, to];
            let next = Next {
                parents,
                ..Next::now(&replaces)
            };
            ana.write(|conn, writer| writer.write(conn, next));
        };
        relate(odd, target);
        let after = Payload::Note(Note {
            story: "in place of the odd one".into(),
            note_type: "decision".into(),
            subject: Some("other".into()),
            project: Some("p".into()),
            refs: vec![(Rel::Replaces, 0)],
            ..Note::default()
        });
        if in_a_circle {
            relate(target, odd);
        } else {
            let parents = vec![odd];
            let next = Next {
                parents,
                ..Next::now(&after)
            };
            ana.write(|conn, writer| writer.write(conn, next));
        }
        // Ben deletes it, and Ana removed him before she heard of that.
        let ben = Machine::new("desktop", 2);
        ben.pull(&ana);
        ben.delete_entry(odd);
        ana.remove(bens, None);
        ana.pull(&ben);
        assert_eq!(ana.status(target), "active", "nothing counts against it");

        let [one, two] = [7, 8].map(|key| Machine::new("another", key));
        for m in [&one, &two] {
            m.name_core(ana.id());
        }
        let is_wordless = |m: &Machine| {
            let sql = "SELECT payload IS NULL FROM record_entries WHERE id = ?1";
            m.one::<bool>(sql, odd.0)
        };
        let mut compared = 0;
        let sent = ana.entries();
        for seed in 0..100 {
            let mut dice = Dice(seed);
            let mut order: Vec<&Entry> = sent.iter().collect();
            dice.shuffle(&mut order);
            let first = begin(&one.conn).unwrap();
            for entry in &order {
                accept(&first, one.core, entry, 0).unwrap();
            }
            let mut held = one.entries();
            dice.shuffle(&mut held);
            let second = begin(&two.conn).unwrap();
            for entry in &held {
                accept(&second, two.core, entry, 0).unwrap();
            }
            if is_wordless(&one) {
                let said = || format!("seed {seed}, in a circle: {in_a_circle}");
                two.snapshot().assert_is(&one.snapshot(), said);
                let status = if in_a_circle { "active" } else { "superseded" };
                assert_eq!(one.status(target), status, "{}", said());
                if compared == 0 {
                    assert_the_program_agrees(&one);
                    enter::assert_verifies(&one);
                }
                compared += 1;
            }
            // Its words come back, and nothing is left of that.
            for entry in &sent {
                accept(&first, one.core, entry, 0).unwrap();
            }
            one.snapshot().assert_is(&ana.snapshot(), String::new);
        }
        assert!(compared > 20, "{compared} copies erased it");
    }
}

// --- Several cores in one ledger

/// Whoever made one core has a seat there, and none in another core the same
/// ledger holds. Their entries can name any id, and none of another core is ever
/// found for them.
#[test]
fn an_entry_takes_nothing_from_another_core() {
    let mut ana = Machine::new("laptop", 1);
    let bens = ana.let_in(public(2), "ben", Role::Writer);
    let target = ana.save("s", "by ana", &[]);
    let eve = Machine::new("eve", 5);
    let hers = eve.save("s", "by eve", &[]);
    let let_in = eve.let_in(public(6), "mallory", Role::Owner);
    let [core, others] = [ana.id(), eve.id()];

    let base = Header {
        kind: Kind::Note as u8,
        core,
        writer: [0; 32],
        seq: 1,
        height: 1,
        created_at: 0,
        prev: others,
        commitment: [0; 32],
        behind: 0,
        parents: vec![],
    };
    let note = br#"{"project":"p","story":"from nobody","subject":"s","type":"decision"}"#;
    let after = Header::from_bytes(&find(&eve, let_in).header).unwrap();
    let key = hex(&public(7));
    let lets = format!(r#"{{"how":"added","key":"{key}","label":"x","role":"owner"}}"#);
    // In Ana's core: after the first entry of Eve's, with the key Eve let into
    // her own, a writer Eve lets in, and a removal of Ben.
    let forged = [
        by_hand(base.clone(), note, 5),
        by_hand(
            Header {
                seq: 0,
                height: after.height + 1,
                prev: let_in,
                ..base.clone()
            },
            note,
            6,
        ),
        by_hand(
            Header {
                kind: Kind::Writer as u8,
                ..base.clone()
            },
            lets.as_bytes(),
            5,
        ),
        by_hand(
            Header {
                kind: Kind::WriterRemoved as u8,
                height: 3,
                parents: vec![bens],
                ..base.clone()
            },
            format!(r#"{{"epoch":9,"seat":"{bens}"}}"#).as_bytes(),
            5,
        ),
    ];
    // In Eve's core: a deletion of Ana's note, a note that replaces it and a
    // relation that says so.
    let at = Header {
        core: others,
        seq: after.seq + 1,
        height: 9,
        prev: let_in,
        ..base
    };
    let to_ana = [
        by_hand(
            Header {
                kind: Kind::Deletion as u8,
                parents: vec![target],
                ..at.clone()
            },
            b"{}",
            5,
        ),
        by_hand(
            Header {
                parents: vec![target],
                ..at.clone()
            },
            br#"{"refs":[["replaces",0]],"story":"instead","type":"decision"}"#,
            5,
        ),
        by_hand(
            Header {
                kind: Kind::Relation as u8,
                parents: vec![hers, target],
                ..at
            },
            br#"{"rel":"replaces"}"#,
            5,
        ),
    ];

    // Whether the entry it names comes before it or after makes no difference.
    let home = ana.core;
    let other = crate::cores::add(&ana.conn, "eve/core").unwrap();
    for (_, entry) in &forged {
        assert_eq!(ana.take(entry), Taken::Waits);
    }
    ana.core = other;
    ana.pull(&eve);
    for (_, entry) in &to_ana {
        assert_eq!(ana.take(entry), Taken::Waits);
    }
    ana.core = home;
    let late = by_hand(
        Header {
            created_at: 1,
            ..Header::from_bytes(&forged[0].1.header).unwrap()
        },
        note,
        5,
    );
    assert_eq!(ana.take(&late.1), Taken::Waits);

    assert_eq!(ana.heads("s"), [target].into());
    assert_eq!(ana.status(target), "active");
    let waiting = |n: usize, m: &Machine| {
        let found = enter::assert_verifies(m);
        assert_eq!((found.waiting, found.unadmitted), (n, 0));
        assert_the_program_agrees(m);
    };
    waiting(forged.len() + 1, &ana);
    let labels = |m: &Machine| -> Vec<String> {
        let seats = writers(&m.conn, m.core).unwrap().seats;
        seats.into_iter().map(|seat| seat.label).collect()
    };
    assert_eq!(labels(&ana), ["laptop", "ben"]);
    // A removal asks after every seat, and comes to an end.
    ana.remove(bens, None);
    waiting(forged.len() + 1, &ana);
    let floor = "SELECT epoch_floor FROM cores WHERE n = ?1";
    assert_eq!(ana.one::<u32>(floor, home), 1);
    ana.core = other;
    waiting(to_ana.len(), &ana);
    assert_eq!(labels(&ana), ["eve", "mallory"]);
    assert_eq!(ana.heads("s"), [hers].into());
}

#[test]
fn a_removal_cuts_what_its_owner_did_not_hold_and_a_second_one_can_keep_more() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    let held = ben.save("s", "ana has this", &[]);
    ana.pull(&ben);
    let late = ben.save("s", "ana does not have this", &[]);
    let later = ben.save("t", "nor this", &[(Relation::Supersedes, held)]);
    let floor =
        |m: &Machine| -> i64 { m.one("SELECT epoch_floor FROM cores WHERE n = ?1", m.core) };
    assert_eq!(floor(&ana), 0);
    ana.remove(seat, None);
    assert_eq!(floor(&ana), 1);

    ana.pull(&ben);
    ben.pull(&ana);
    for m in [&ana, &ben] {
        let refused = [(late, "refused"), (later, "refused"), (held, "active")];
        for (id, status) in refused {
            assert_eq!(m.status(id), status);
        }
        assert_eq!(m.heads("s"), [held].into());
        assert!(m.heads("t").is_empty());
        assert!(m.snapshot().refs.is_empty(), "it says nothing any more");
        assert_eq!(floor(m), 1);
        assert!(m.snapshot().seats[&seat].2);
    }

    // Ana wants one of them after all.
    ana.remove(seat, Some(late));
    ben.pull(&ana);
    for m in [&ana, &ben] {
        assert_eq!(m.heads("s"), [late].into());
        assert_eq!(m.status(later), "refused");
        assert!(m.snapshot().seats[&seat].2, "the seat has still ended");
    }
    // Nor does the floor go down: this copy has sealed with a later key.
    let sealed = "UPDATE cores SET epoch_floor = 5 WHERE n = ?1";
    ana.conn.execute(sealed, [ana.core]).unwrap();
    ana.remove(seat, Some(later));
    assert_eq!(floor(&ana), 5);
    assert_eq!(
        ana.heads("s"),
        [late].into(),
        "a note under it was replaced"
    );
    assert_eq!(ana.status(held), "superseded");
    assert_eq!(ana.heads("t"), [later].into());
    assert_the_program_agrees(&ana);
}

/// What a removed owner let in goes with it, and comes back when the removal
/// that ended its seat does not apply.
#[test]
fn a_seat_ends_with_the_entry_that_made_it() {
    let [ana, ben, cleo, dan] = [("ana", 1), ("ben", 2), ("cleo", 3), ("dan", 4)]
        .map(|(name, key)| Machine::new(name, key));
    let bens = ana.let_in(public(2), "ben", Role::Owner);
    let cleos = ana.let_in(public(3), "cleo", Role::Owner);
    ben.pull(&ana);
    cleo.pull(&ana);
    // Cleo lets Dan in after Ben has removed her, and nobody knows yet.
    let bens_removal = ben.remove(cleos, None);
    let dans = cleo.let_in(public(4), "dan", Role::Writer);
    dan.pull(&cleo);
    let note = dan.save("s", "a note", &[]);
    ana.pull(&ben);
    ana.pull(&dan);
    assert_eq!(ana.state(dans), State::AfterRemoval);
    assert_eq!(ana.state(note), State::AfterRemoval);
    assert!(ana.snapshot().seats[&dans].2);
    // It is the same for whoever hears of Dan first.
    let reader = Machine::new("reader", 7);
    reader.pull(&dan);
    assert_eq!(reader.heads("s"), [note].into());
    reader.pull(&ben);
    reader.snapshot().assert_is(&ana.snapshot(), String::new);
    // A removal can keep what a seat wrote, but not the seat.
    ana.remove(dans, Some(note));
    assert_eq!(ana.state(note), State::AfterRemoval);

    // Ana had removed Ben before he did that.
    let other = Machine::new("ana", 1);
    other.name_core(ana.id());
    for entry in ana.entries() {
        if entry.header[34..66] == public(1) {
            other.take(&entry);
        }
    }
    let mut other = other;
    other.install.given = Some(format!("{} {}", seed(9), seed(1)));
    other.remove(bens, None);
    ana.pull(&other);
    assert_eq!(ana.state(dans), State::Counts);
    assert!(!ana.snapshot().seats[&cleos].2);
    assert_eq!(ana.heads("s"), [note].into());
    assert_the_program_agrees(&ana);

    // She hears of what Ben did, and lets it stand.
    other.pull(&ana);
    other.remove(bens, Some(bens_removal));
    ana.pull(&other);
    assert_eq!(ana.state(bens_removal), State::Counts);
    assert!(ana.snapshot().seats[&cleos].2);
    assert_eq!(ana.state(note), State::AfterRemoval);
    assert!(ana.heads("s").is_empty());
    assert_the_program_agrees(&ana);
}

#[test]
fn erased_words_are_in_no_table_and_not_in_the_file() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    // It still has the tables of an older crag, which hold words too.
    let conn = Connection::open(&ledger).unwrap();
    schema::ensure(&conn).unwrap();
    let m = Machine::over(conn, install("laptop", None, Some(file_of(&ledger))));
    m.conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let ana = Machine::new("ana", 1);
    let words = Payload::Note(Note {
        story: "the password is Xylophon".into(),
        note_type: "fact".into(),
        headline: Some("a Xylophon headline".into()),
        subject: Some("xylophon.key".into()),
        project: Some("xylophon".into()),
        tags: Some("xylophon".into()),
        chain: vec![Link {
            kind: "session".into(),
            name: "xylophon".into(),
            vouched: None,
        }],
        files: vec![crag_record::FileSeen {
            path: "src/xylophon.rs".into(),
            sha256: None,
            commit: None,
        }],
        ..Note::default()
    });
    let id = ana.write(|conn, writer| Ok(writer.write(conn, Next::now(&words))?.1));
    let kept = ana.save("s", "nothing to see", &[]);
    let second = ana.save("u", "the other password is marzipan", &[]);
    let sent = find(&ana, id);
    m.pull(&ana);
    let note = note_named(&m.conn, &id).unwrap().unwrap();
    m.conn
        .execute_batch(&format!(
            "UPDATE insights SET context = 'xylophon' WHERE id = {note};
             INSERT INTO note_edits VALUES ({note}, 's', 'p', 'xylophon.rs');
             INSERT INTO note_sentences VALUES ({note}, 0, 0, 9, CAST('xylophon' AS BLOB));
             INSERT INTO source_embeddings VALUES ({note}, 'm', 1, CAST('xylophon' AS BLOB), 't');"
        ))
        .unwrap();
    // As a bridge does, which has the ledger open for as long as it runs. While
    // somebody has, SQLite does not write the log into the file by itself.
    let open = Connection::open(&ledger).unwrap();
    open.query_row("SELECT COUNT(*) FROM insights", [], |_| Ok(()))
        .unwrap();
    let is_in_file = |word: &[u8]| {
        let log = ledger.with_file_name("a.db-wal");
        [&ledger, &log].iter().any(|file| {
            let bytes = std::fs::read(file).unwrap().to_ascii_lowercase();
            bytes.windows(word.len()).any(|at| at == word)
        })
    };
    let in_file = || is_in_file(b"xylophon");
    assert!(in_file());

    ana.delete(id);
    m.pull(&ana);
    assert_eq!(m.status(id), "deleted");
    let tables: Vec<String> = m
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for table in tables {
        let mut stmt = m.conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for at in 0..columns {
                let value: rusqlite::types::Value = row.get(at).unwrap();
                let shown = format!("{value:?}").to_lowercase();
                assert!(!shown.contains("xylophon"), "{table}: {shown}");
            }
        }
    }
    assert!(!in_file());

    // Its header still verifies, and a copy that has the words does not bring
    // them back.
    assert_eq!(find(&m, id).check(&ana.id()).unwrap().0, id);
    assert_eq!(m.take(&sent), Taken::Known);
    assert!(!in_file());
    assert_eq!(m.status(kept), "active");
    assert_eq!(m.export(), ana.export());

    // And so does the next one.
    assert!(is_in_file(b"marzipan"));
    ana.delete(second);
    m.pull(&ana);
    assert!(!is_in_file(b"marzipan"));
    let left = "SELECT COUNT(*) FROM insights_fts WHERE insights_fts MATCH ?1";
    assert_eq!(m.one::<i64>(left, "marzipan OR xylophon"), 0);
    assert_eq!(m.one::<i64>(left, "nothing"), 1);
}

/// The log cannot be written into the file under somebody who reads. That is
/// known, and the next change does it.
#[test]
fn erased_words_that_a_reader_holds_in_the_files_go_with_the_next_change() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    m.conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let waits = "PRAGMA busy_timeout = 4321";
    m.conn.query_row(waits, [], |_| Ok(())).unwrap();
    let id = m.save("s", "the password is Xylophon", &[]);
    assert!(!has_erased_in_log(&m.conn).unwrap());
    let reader = Connection::open(&ledger).unwrap();
    let reading = reader.unchecked_transaction().unwrap();
    let count = "SELECT COUNT(*) FROM insights";
    reading.query_row(count, [], |_| Ok(())).unwrap();
    let is_in = |file: &str| {
        let bytes = std::fs::read(ledger.with_file_name(file)).unwrap();
        bytes.windows(8).any(|at| at == b"Xylophon")
    };

    m.delete(id);
    assert!(has_erased_in_log(&m.conn).unwrap());
    assert!(is_in("a.db-wal") || is_in("a.db"));
    // How long this connection waits for anything else stays as it was.
    let waits: i64 = m
        .conn
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!(waits, 4321);
    drop(reading);
    m.save("s", "nothing to see", &[]);
    assert!(!has_erased_in_log(&m.conn).unwrap());
    assert!(!is_in("a.db-wal") && !is_in("a.db"));
}

/// A secret goes at once. The others hear of it when this ledger can sign.
#[test]
fn a_deletion_that_could_not_be_signed_is_signed_before_anything_else() {
    use Relation::Supersedes;
    let mut ana = Machine::new("laptop", 1);
    let old = ana.save("s", "the old value", &[]);
    let id = ana.save("s", "a password", &[(Supersedes, old)]);
    // What a relation says of a deleted note stays, and has no effect.
    let other = ana.save("t", "something else", &[]);
    ana.relate(id, Supersedes, other);
    assert!(ana.heads("t").is_empty());
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);

    let given = ana.install.given.take();
    let deleted = delete(&ana.conn, &ana.install, ana.number(id)).unwrap();
    assert_eq!(
        deleted,
        Deleted {
            core: "acme/backend".into(),
            signed: true,
            stands_again: vec![ana.number(old), ana.number(other)],
            owed: Some("this ledger signs with CRAG_WRITER_KEY, which is not set here".into()),
            left: vec![],
        }
    );
    assert_eq!(ana.status(id), "deleted");
    assert_eq!(
        ana.heads("s"),
        [old].into(),
        "what it replaced stands again"
    );
    assert_eq!(ana.heads("t"), [other].into());
    // Its words do not come back meanwhile.
    ana.pull(&ben);
    assert_eq!(ana.status(id), "deleted");

    ana.install.given = given;
    let next = ana.save("s", "the next value", &[]);
    ben.pull(&ana);
    assert_eq!(ben.status(id), "deleted");
    for m in [&ana, &ben] {
        assert_eq!(m.heads("s"), [next].into());
        assert_eq!(m.heads("t"), [other].into());
    }
    let kinds: Vec<u8> = ana.entries().iter().map(|entry| entry.header[1]).collect();
    let [.., deletion, note] = kinds[..] else {
        panic!("{kinds:?}")
    };
    assert_eq!([deletion, note], [Kind::Deletion as u8, Kind::Note as u8]);
    let owed = "SELECT COUNT(*) FROM note_origin WHERE deletion_owed IS NOT NULL AND core > ?1";
    assert_eq!(ana.one::<i64>(owed, 0), 0);
}

// --- What the notes tables show

#[test]
fn the_heads_of_a_subject_are_of_one_core_and_one_project() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let shared = Machine::on_disk("laptop", &ledger);
    let personal = Machine {
        core: 1,
        ..Machine::on_disk("laptop", &ledger)
    };
    let [ours, mine] = [&shared, &personal].map(|m| m.save("s", "a note", &[]));
    assert_eq!(shared.heads("s"), [ours].into());
    assert_eq!(personal.heads("s"), [mine].into());

    // An absent project is an empty one, and neither is another.
    let note = |project: Option<&str>, created_at: u64| {
        let words = Payload::Note(Note {
            story: "a note".into(),
            note_type: "decision".into(),
            subject: Some("s".into()),
            project: project.map(Into::into),
            ..Note::default()
        });
        let next = Next {
            created_at,
            ..Next::now(&words)
        };
        shared.write(|conn, writer| Ok(writer.write(conn, next)?.1))
    };
    let none = [note(None, 1), note(Some(""), 2)];
    note(Some("P"), 3);
    let heads = |project: Option<&str>| -> Vec<Id> {
        let heads = crate::subject::heads(&shared.conn, shared.core, project, "s").unwrap();
        heads.into_iter().map(|note| shared.entry(note)).collect()
    };
    assert_eq!(heads(None), [none[1], none[0]], "the newest first");
    assert_eq!(heads(Some("")), heads(None));
    assert_eq!(heads(Some("p")), [ours]);
    assert_eq!(heads(Some("no")), []);
    let other = crate::subject::heads(&shared.conn, shared.core, None, "S").unwrap();
    assert_eq!(other, [] as [i64; 0], "a subject is compared byte for byte");
}

#[test]
fn a_note_replaced_twice_is_shown_under_the_one_with_the_higher_place() {
    use Relation::Supersedes;
    let ana = Machine::new("laptop", 1);
    ana.let_in(public(2), "ben", Role::Writer);
    let old = ana.save("s", "the old value", &[]);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    // Ben writes more before he replaces it, so his note has the higher place.
    ben.save("t", "something else", &[]);
    let his = ben.save("s", "his value", &[(Supersedes, old)]);

    // Hers is not signed yet when his comes, and has no place to compare.
    let hers = ana.save_unsigned("s", "her value", &[(Supersedes, old)]);
    ana.pull(&ben);
    let by = |m: &Machine| m.snapshot().notes[&old].1;
    let note = note_named(&ana.conn, &old).unwrap().unwrap();
    let shown = "SELECT superseded_by FROM insights WHERE id = ?1";
    assert_eq!(ana.one::<i64>(shown, note), hers);
    let hers = ana.sign(hers);
    assert_eq!(by(&ana), Some(his));
    ben.pull(&ana);
    assert_eq!(by(&ben), Some(his));
    ben.snapshot().assert_is(&ana.snapshot(), String::new);

    // Without his it is the other one, and without both it is live again.
    ana.delete(his);
    assert_eq!(by(&ana), Some(hers));
    ana.delete(hers);
    assert_eq!(ana.snapshot().notes[&old], ("active".into(), None));
}

/// Released crags let the row of a relation, the replacement and the status
/// say different things. A later relation to such a note changes none of it.
#[test]
fn what_a_released_crag_left_untidy_stays_as_it_was() {
    let m = Machine::new("laptop", 1);
    let note = |words: &str| m.save_unsigned("s", words, &[]);
    let by = note("the replacement");
    let ids: Vec<i64> = (0..6).map(|i| note(&format!("old {i}"))).collect();
    m.conn
        .execute_batch(&format!(
            "UPDATE insights SET superseded_by = {by}, status = 'superseded' WHERE id = {};
             UPDATE insights SET superseded_by = {by} WHERE id = {};
             UPDATE insights SET status = 'superseded' WHERE id = {};
             UPDATE insights SET status = 'archived' WHERE id = {};
             UPDATE insights SET status = 'proposed' WHERE id = {};
             UPDATE insights SET superseded_by = {by}, status = 'superseded' WHERE id = {};
             INSERT INTO note_refs (note_id, ref_id, relation, declared_at)
             VALUES ({by}, {}, 'supersedes', 't'), ({by}, {}, 'see', 't');",
            ids[0], ids[1], ids[2], ids[3], ids[4], ids[5], ids[0], ids[5],
        ))
        .unwrap();
    let state = |id: i64| -> (Option<String>, Option<i64>, Option<String>) {
        let sql = "SELECT status, superseded_by, superseded_at FROM insights WHERE id = ?1";
        let row = m
            .conn
            .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
        row.unwrap()
    };
    let before: Vec<_> = ids.iter().map(|id| state(*id)).collect();
    for id in ids.iter().chain([&by]) {
        m.sign(*id);
    }
    let entries: Vec<Id> = ids.iter().map(|id| m.entry(*id)).collect();
    for entry in &entries {
        m.save("t", "mentions it", &[(Relation::See, *entry)]);
    }
    let after: Vec<_> = ids.iter().map(|id| state(*id)).collect();
    assert_eq!(after, before);

    // Two that replace each other hid both. By the record neither is replaced.
    let pair = [note("one of two"), note("the other")];
    for (a, b) in [(pair[0], pair[1]), (pair[1], pair[0])] {
        let refs = [Ref {
            relation: Relation::Supersedes,
            id: b,
        }];
        crate::refs::declare_on(&m.conn, a, &refs).unwrap();
        let sql = "UPDATE insights SET superseded_by = ?1, superseded_at = 't',
                          status = 'superseded' WHERE id = ?2";
        m.conn.execute(sql, [a, b]).unwrap();
    }
    let shown = |id: &i64| state(*id).0.unwrap();
    assert_eq!(pair.each_ref().map(shown), ["superseded", "superseded"]);
    // The first is signed before the note it names. What it says about that one
    // becomes an entry of its own.
    let [first, second] = pair.map(|id| m.sign(id));
    m.relate(first, Relation::Supersedes, second);
    assert_eq!(pair.each_ref().map(shown), ["active", "active"]);
}

#[test]
fn a_note_of_someone_else_arrives_with_its_files_and_its_date() {
    let ana = Machine::new("laptop", 1);
    let hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    let words = |entered: Option<Late>, saved_at: Option<u64>| {
        Payload::Note(Note {
            story: "a note".into(),
            note_type: "decision".into(),
            files: vec![crag_record::FileSeen {
                path: "deploy/key.md".into(),
                sha256: Some(hash.into()),
                commit: None,
            }],
            entered,
            saved_at,
            ..Note::default()
        })
    };
    let reader = Machine::new("reader", 2);
    for (entered, saved_at, shown) in [
        (None, None, Some("2025-12-22T10:40:00.000001+00:00")),
        (
            Some(Late::Late),
            Some(1_000_000),
            Some("1970-01-01T00:00:01.000000+00:00"),
        ),
        (Some(Late::Moved), None, None),
    ] {
        let words = words(entered, saved_at);
        let next = Next {
            created_at: 1_766_400_000_000_001,
            ..Next::now(&words)
        };
        let id = ana.write(|conn, writer| Ok(writer.write(conn, next)?.1));
        reader.pull(&ana);
        let note = note_named(&reader.conn, &id).unwrap().unwrap();
        let saved = "SELECT created_at FROM insights WHERE id = ?1";
        assert_eq!(reader.one::<Option<String>>(saved, note).as_deref(), shown);
        let files = crate::files::of_note(&reader.conn, note).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel.as_deref(), Some("deploy/key.md"));
        assert_eq!(files[0].sha256.as_deref(), Some(hash));
        assert_eq!((&files[0].repo, &files[0].commit_at), (&None, &None));
    }
}

// --- Cores nobody planned

/// Machines that do whatever the dice say, and pass on some of what they hold.
/// The copied ones have their ledger in the folder.
fn play(seed: u64, folder: &Folder) -> Vec<Machine> {
    use Relation::{BuildsOn, See, Supersedes, Unrelated};
    let mut dice = Dice(seed);
    let mut machines = vec![Machine::new("one", 1)];
    machines[0].open();
    let mut next_key = 100;
    for step in 0..60 {
        let at = dice.roll(machines.len());
        let m = &mut machines[at];
        // A key that was used twice needs another one, which only a person
        // can put in the variable.
        if m.try_write(|_, _| Ok(())).is_err() {
            next_key += 1;
            let old = m.install.given.take().unwrap();
            m.install.given = Some(format!("{} {old}", self::seed(next_key)));
            if m.try_write(|_, _| Ok(())).is_err() {
                continue; // It was removed.
            }
        }
        let m = &machines[at];
        let pick = |dice: &mut Dice, kinds: &str| -> Option<Id> {
            let sql = format!(
                "SELECT e.id FROM record_entries e LEFT JOIN note_origin o ON o.entry = e.n
                  WHERE e.core = ?1 AND e.state IN (0, 3) AND ({kinds}) ORDER BY e.height, e.id"
            );
            let mut stmt = m.conn.prepare(&sql).unwrap();
            let all = stmt.query_map([m.core], |r| Ok(Id(r.get(0)?))).unwrap();
            let all: Vec<Id> = all.collect::<rusqlite::Result<_>>().unwrap();
            (!all.is_empty()).then(|| all[dice.roll(all.len())])
        };
        let note = "e.kind = 3 AND o.note_id IS NOT NULL";
        let relation = [Supersedes, Supersedes, BuildsOn, See, Unrelated][dice.roll(5)];
        let subject = ["a", "b", "c"][dice.roll(3)];
        match dice.roll(20) {
            0..=6 => {
                let mut refs: Vec<(Relation, Id)> = Vec::new();
                for _ in 0..dice.roll(3) {
                    if let Some(to) = pick(&mut dice, note) {
                        if !refs.iter().any(|(_, id)| *id == to) {
                            refs.push((relation, to));
                        }
                    }
                }
                m.save(subject, &format!("step {step}"), &refs);
            }
            7..=9 => {
                if let (Some(a), Some(b)) = (pick(&mut dice, note), pick(&mut dice, note)) {
                    if a != b {
                        m.relate(a, relation, b);
                    }
                }
            }
            10 => {
                if let Some(note) = pick(&mut dice, note) {
                    // It can have been deleted before.
                    let _ = delete(&m.conn, &m.install, m.number(note));
                }
            }
            11 => {
                if let Some(above) = pick(&mut dice, note) {
                    let n = number(&m.conn, &above).unwrap().unwrap();
                    let under = links(&m.conn, n).unwrap().over;
                    let under = under.first().map(|n| header_id(&m.conn, *n));
                    m.late(subject, above, under.filter(|_| dice.roll(2) == 0));
                }
            }
            12 | 13 if machines.len() < 5 => {
                next_key += 1;
                let role = [Role::Writer, Role::Owner][dice.roll(2)];
                let payload = Payload::Writer(LetIn::Added {
                    key: public(next_key),
                    role,
                    label: format!("key {next_key}"),
                });
                let let_in = |conn: &Connection, writer: &mut Writer| {
                    Ok(writer.write(conn, Next::now(&payload))?.1)
                };
                if m.try_write(let_in).is_ok() {
                    let new = Machine::new("new", next_key);
                    new.pull(m);
                    machines.push(new);
                }
            }
            14 if machines.len() < 5 => {
                let twin = m.copy(folder);
                machines.push(twin);
            }
            15 => {
                let seats = "e.n IN (SELECT n FROM record_seats) AND e.height > 0";
                if let Some(seat) = pick(&mut dice, seats) {
                    let n = number(&m.conn, &seat).unwrap().unwrap();
                    let of_seat = format!("e.seat = {n}");
                    let last = pick(&mut dice, &of_seat).filter(|_| dice.roll(3) == 0);
                    let _ = m.try_remove(seat, last);
                }
            }
            _ => {
                // Some of what another one has, in no order at all.
                let from = &machines[dice.roll(machines.len())];
                let mut entries = from.entries();
                dice.shuffle(&mut entries);
                let most = [entries.len(), entries.len() / 2, 5][dice.roll(3)];
                for entry in entries.iter().take(most) {
                    m.take(entry);
                }
            }
        }
    }
    machines
}

fn header_id(conn: &Connection, n: i64) -> Id {
    let sql = "SELECT id FROM record_entries WHERE n = ?1";
    Id(conn.query_row(sql, [n], |r| r.get(0)).unwrap())
}

/// Plays with these dice, lets everybody have everything, and asserts that all
/// copies, one made from an export, and the program say the same.
fn assert_all_agree(seed: u64) {
    let folder = Folder::new();
    let machines = play(seed, &folder);
    // First everybody gets every entry. Then those get their words again who had
    // erased them for a deletion that turned out not to count.
    let (first, others) = machines.split_first().unwrap();
    for _ in 0..2 {
        for other in others {
            first.pull(other);
        }
        for other in others {
            other.pull(first);
        }
    }
    let whole = first.snapshot();
    let export = first.export();
    let said = || format!("seed {seed} of\n{export}");
    for other in others {
        other.snapshot().assert_is(&whole, said);
        assert_eq!(other.export(), export, "{}", said());
    }
    let last = Machine::new("last", 99);
    last.name_core(first.id());
    let mut entries = first.entries();
    Dice(seed).shuffle(&mut entries);
    for entry in entries.iter().chain(&entries) {
        last.take(entry);
    }
    last.snapshot().assert_is(&whole, said);
    assert_eq!(last.export(), export, "{}", said());
    assert_the_program_agrees(first);
}

#[test]
fn copies_that_hold_the_same_entries_say_the_same() {
    for seed in 0..5 {
        assert_all_agree(seed);
    }
}

/// More of the same, for whoever changes how an entry takes effect. The first
/// seed and how many: `CRAG_RECORD_SEEDS=1000,500`.
#[test]
#[ignore = "a long run, by hand"]
fn copies_that_hold_the_same_entries_say_the_same_for_long() {
    let seeds = std::env::var("CRAG_RECORD_SEEDS").unwrap_or_else(|_| "1000,500".into());
    let (first, count) = seeds.split_once(',').unwrap();
    let first: u64 = first.parse().unwrap();
    for seed in first..first + count.parse::<u64>().unwrap() {
        assert_all_agree(seed);
    }
}
