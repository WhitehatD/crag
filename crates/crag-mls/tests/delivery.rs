//! Devices and the server together: the sync loop on one side, a session in
//! SQLite on the other, and between them JSON, lost requests and commits in the
//! wrong order.

use crag_crypto::{ed25519, p256, KeyStore};
use crag_mls::server::{self, Session};
use crag_mls::{
    AuthenticationService, Change, Client, Commit, DeliveryService, Error, GroupKeys, KeyPackages,
    Member, News, Op, OpenMls, Posted, ServerError,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const CORE: &str = "acme/notes";

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

/// Whose each key is, as the core's owner signed it, and who may change the
/// members. A device's name is its person's, a slash, and what it is.
#[derive(Default)]
struct Team {
    known: RwLock<Vec<Member>>,
    /// Who may only read, and since which epoch.
    readers: RwLock<Vec<(&'static str, u64)>>,
    /// Who may add devices of their own, and change nothing else.
    own_only: RwLock<Vec<&'static str>>,
    /// The latest epoch the owner's record speaks of, or an invitation.
    reached: RwLock<u64>,
    /// What no device wants to do any more.
    unwanted: RwLock<Vec<Op>>,
}

impl Team {
    /// The same devices, and no rule about what they may do.
    fn lax(&self) -> Arc<Team> {
        Arc::new(Team {
            known: self.known.read().unwrap().clone().into(),
            ..Team::default()
        })
    }
}

impl AuthenticationService for Team {
    type Principal = String;

    fn validate(&self, _core: &str, credential: &Member) -> Result<String, String> {
        match self.known.read().unwrap().contains(credential) {
            true => Ok(person(credential)),
            false => Err("no such device".into()),
        }
    }

    fn may(&self, _core: &str, epoch: u64, by: &String, op: &Op) -> bool {
        let readers = self.readers.read().unwrap();
        let reads = readers
            .iter()
            .any(|(who, since)| who == by && *since <= epoch);
        let own_only = self.own_only.read().unwrap().iter().any(|who| who == by);
        let own = matches!(op, Op::Add(member) if person(member) == *by);
        !reads && (own || !own_only)
    }

    fn reached(&self, _core: &str) -> u64 {
        *self.reached.read().unwrap()
    }

    fn wants(&self, _core: &str, _epoch: u64, op: &Op) -> bool {
        !self.unwanted.read().unwrap().contains(op)
    }
}

fn person(member: &Member) -> String {
    member.name.split('/').next().unwrap().into()
}

/// The server's database and what it knows of the team.
struct Server {
    dir: TempDir,
    team: Arc<Team>,
}

impl Server {
    fn new() -> Server {
        let server = Server {
            dir: tempfile::tempdir().unwrap(),
            team: Arc::default(),
        };
        let db = server.connect();
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        server::create_tables(&db).unwrap();
        server::create_tables(&db).unwrap();
        server
    }

    /// One that has what this one has now, goes its own way from here, and
    /// lets every device do anything.
    fn crooked(&self) -> Server {
        let copy = Server {
            dir: tempfile::tempdir().unwrap(),
            team: self.team.lax(),
        };
        let file = copy.dir.path().join("cores.db");
        let sql = "VACUUM INTO ?1";
        self.connect()
            .execute(sql, [file.to_str().unwrap()])
            .unwrap();
        copy
    }

    /// Drops every commit after `epoch`.
    fn rewind(&self, epoch: u64) {
        let mut db = self.connect();
        let tx = db.transaction().unwrap();
        server::rewind(&tx, CORE, epoch).unwrap();
        tx.commit().unwrap();
    }

    /// Each device has a connection of its own, as each process would.
    fn connect(&self) -> Connection {
        let mut db = Connection::open(self.dir.path().join("cores.db")).unwrap();
        db.busy_timeout(Duration::from_secs(30)).unwrap();
        db.set_transaction_behavior(TransactionBehavior::Immediate);
        db
    }

    fn device(&self, name: &str) -> Device {
        let key = ed25519::SigningKey::generate().unwrap();
        self.device_with(name, key)
    }

    fn device_with(&self, name: &str, key: impl KeyStore + Send + Sync + 'static) -> Device {
        let device = self.process(Arc::new(tempfile::tempdir().unwrap()), name, key);
        let member = device.keys.member();
        self.team.known.write().unwrap().push(member);
        device
    }

    fn process(
        &self,
        dir: Arc<TempDir>,
        name: &str,
        key: impl KeyStore + Send + Sync + 'static,
    ) -> Device {
        let keys = OpenMls::open(dir.path(), name, key).unwrap();
        let member = keys.member();
        Device {
            dir,
            keys,
            team: self.team.clone(),
            line: Line::new(self, member),
        }
    }

    /// Processes of one device: a daemon, a hook, a command in a terminal. They
    /// share its directory and its key, and each has its own way to the server.
    fn processes<const N: usize>(&self, name: &str) -> [Arc<Device>; N] {
        let seed = *ed25519::SigningKey::generate().unwrap().expose_seed();
        let key = || ed25519::SigningKey::from_seed(&seed).unwrap();
        let dir = self.device_with(name, key()).dir;
        std::array::from_fn(|_| Arc::new(self.process(dir.clone(), name, key())))
    }

    /// Emily's core with Ben in it, whose device runs two processes, and Dan, who
    /// waits to be let in.
    fn two_processes(&self) -> (Arc<Device>, [Arc<Device>; 2], Arc<Device>) {
        let (emily, bens) = (self.core(), self.processes("ben/pc"));
        let dan = self.device("dan/pc");
        emily.lets_in(&bens[0]);
        dan.sync();
        (Arc::new(emily), bens, Arc::new(dan))
    }

    /// Emily's laptop makes the core.
    fn core(&self) -> Device {
        let emily = self.device("emily/laptop");
        emily.keys.create(CORE).unwrap();
        emily.line.ask(|session, tx| session.start(tx)).unwrap();
        emily
    }

    /// Emily makes the core and adds Ben, then Cat.
    fn three(&self) -> (Device, Device, Device) {
        let (emily, ben, cat) = (self.core(), self.device("ben/pc"), self.device("cat/pc"));
        emily.lets_in(&ben);
        emily.lets_in(&cat);
        ben.sync();
        (emily, ben, cat)
    }

    fn members(&self) -> Vec<String> {
        let members = server::members(&self.connect(), CORE).unwrap();
        members.into_iter().map(|member| member.name).collect()
    }

    fn epoch(&self) -> Option<u64> {
        server::epoch(&self.connect(), CORE).unwrap()
    }
}

struct Device {
    dir: Arc<TempDir>,
    keys: OpenMls,
    /// What this device believes, which can differ from what the server does.
    team: Arc<Team>,
    line: Line,
}

impl Device {
    fn client(&self) -> Client<'_, Line, Team> {
        Client {
            keys: &self.keys,
            server: &self.line,
            team: &self.team,
        }
    }

    fn sync(&self) -> Vec<Change> {
        self.client().sync(CORE).unwrap()
    }

    fn add(&self, new: &Device) -> Result<Vec<Change>, Error> {
        self.client().change(CORE, &Op::Add(new.keys.member()))
    }

    fn remove(&self, old: &Device) -> Result<Vec<Change>, Error> {
        self.client().change(CORE, &Op::Remove(old.keys.member()))
    }

    fn renew(&self) -> Result<Vec<Change>, Error> {
        self.client().change(CORE, &Op::Renew(self.keys.member()))
    }

    /// Someone new asks, this device adds them, and they join.
    fn lets_in(&self, new: &Device) {
        assert!(new.sync().is_empty());
        self.add(new).unwrap();
        assert_eq!(new.sync().len(), 1);
    }

    /// Makes everything the device has on disk this old.
    fn ages(&self, age: Duration) {
        let time = SystemTime::now() - age;
        for file in self.files() {
            let file = File::options().write(true).open(file);
            file.unwrap().set_modified(time).unwrap();
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let files = std::fs::read_dir(self.dir.path()).unwrap();
        files.map(|file| file.unwrap().path()).collect()
    }

    /// The same device, with another server and other beliefs.
    fn moved(self, server: &Server, team: Arc<Team>) -> Device {
        Device {
            line: Line::new(server, self.keys.member()),
            team,
            ..self
        }
    }

    fn wants(&self) -> Vec<Op> {
        let wanted = self.keys.wanted(CORE).unwrap();
        wanted.into_iter().map(|wanted| wanted.op).collect()
    }

    fn epoch(&self) -> u64 {
        self.keys.epoch(CORE).unwrap()
    }

    /// The keys it set aside for an epoch.
    fn old(&self, epoch: u64) -> Vec<[u8; 32]> {
        let keys = self.keys.old_keys(CORE, epoch).unwrap();
        keys.iter().map(|key| *key.expose()).collect()
    }

    fn core_keys(&self) -> Vec<[u8; 32]> {
        (0..=self.epoch())
            .map(|epoch| *self.keys.core_key(CORE, epoch).unwrap().expose())
            .collect()
    }
}

/// Everyone is at the server's epoch and has every key.
fn assert_together(server: &Server, devices: &[&Device]) {
    let keys = devices[0].core_keys();
    assert_eq!(server.epoch(), Some(keys.len() as u64 - 1));
    for device in devices {
        assert_eq!(device.core_keys(), keys, "{}", device.line.member.name);
    }
    let mut names: Vec<_> = devices.iter().map(|d| d.line.member.name.clone()).collect();
    let mut members = server.members();
    names.sort();
    members.sort();
    assert_eq!(members, names);
}

/// What can happen to the next request it is about.
#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    None,
    /// It never arrives.
    Lost(Request),
    /// A commit arrives, and the answer does not.
    AnswerLost,
    /// Commits arrive backwards, twice, and without the second of them.
    Shuffled,
    /// The server says there is more and does not give it.
    Withheld,
    /// The server says that it is at this epoch.
    Boasts(u64),
    /// The server says that it has no key packages.
    Emptied,
}

/// In the order they are counted in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Request {
    Fetch,
    Publish,
    KeyPackage,
    Post,
}

/// A device's way to the server, and its handler there.
struct Line {
    core: &'static str,
    db: Mutex<Connection>,
    team: Arc<Team>,
    /// Whose token comes with the requests.
    caller: String,
    member: Member,
    trouble: Mutex<Trouble>,
    /// What the server says every commit does, when it lies.
    says: Mutex<Option<Op>>,
    /// What others do while this device waits for its next request of a kind.
    #[allow(clippy::type_complexity)]
    meanwhile: Mutex<Option<(Request, Box<dyn FnOnce() + Send>)>>,
    requests: Mutex<[usize; 4]>,
}

impl Line {
    fn new(server: &Server, member: Member) -> Line {
        Line {
            core: CORE,
            db: Mutex::new(server.connect()),
            team: server.team.clone(),
            caller: person(&member),
            member,
            trouble: Mutex::new(Trouble::None),
            says: Mutex::default(),
            meanwhile: Mutex::default(),
            requests: Mutex::default(),
        }
    }

    fn ask<T>(
        &self,
        request: impl FnOnce(&Session<'_, Team>, &Transaction<'_>) -> Result<T, server::Error>,
    ) -> Result<T, server::Error> {
        let session = Session::open(&*self.team, self.core, &self.caller, &self.member)?;
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let answer = request(&session, &tx)?;
        tx.commit()?;
        Ok(answer)
    }

    fn requests(&self) -> [usize; 4] {
        *self.requests.lock().unwrap()
    }

    /// The trouble the next request is in.
    fn will(&self, trouble: Trouble) -> Trouble {
        std::mem::replace(&mut *self.trouble.lock().unwrap(), trouble)
    }

    /// Counts a request, which gets lost if that is its trouble.
    fn count(&self, kind: Request) -> Result<(), ServerError> {
        self.requests.lock().unwrap()[kind as usize] += 1;
        let mut trouble = self.trouble.lock().unwrap();
        match *trouble == Trouble::Lost(kind) && kind != Request::Post {
            true => {
                *trouble = Trouble::None;
                Err("no route".into())
            }
            false => Ok(()),
        }
    }

    fn meanwhile(&self, kind: Request, others: impl FnOnce() + Send + 'static) {
        *self.meanwhile.lock().unwrap() = Some((kind, Box::new(others)));
    }

    fn wait(&self, kind: Request) {
        let mut meanwhile = self.meanwhile.lock().unwrap();
        let others = meanwhile.take_if(|(during, _)| *during == kind);
        drop(meanwhile);
        if let Some((_, others)) = others {
            others();
        }
    }
}

/// There and back as JSON.
fn sent<T: Serialize + DeserializeOwned>(value: &T) -> T {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

impl DeliveryService for Line {
    fn fetch(&self, core: &str, at: Option<u64>) -> Result<News, ServerError> {
        assert_eq!(core, self.core);
        self.count(Request::Fetch)?;
        let mut news = sent(&self.ask(|session, tx| session.fetch(tx, at))?);
        if let Some(op) = &*self.says.lock().unwrap() {
            news.commits.iter_mut().for_each(|c| c.op = op.clone());
        }
        let trouble = *self.trouble.lock().unwrap();
        match trouble {
            Trouble::Shuffled => {
                self.will(Trouble::None);
                news.commits.remove(1);
                news.commits.extend(news.commits.clone());
                news.commits.reverse();
            }
            Trouble::Withheld => news.commits.clear(),
            Trouble::Boasts(epoch) => news.epoch = Some(epoch),
            Trouble::Emptied => (news.one_time_left, news.set) = (0, Vec::new()),
            _ => {}
        }
        self.wait(Request::Fetch);
        Ok(news)
    }

    fn publish(&self, _core: &str, packages: &KeyPackages) -> Result<(), ServerError> {
        self.count(Request::Publish)?;
        Ok(self.ask(|session, tx| session.publish(tx, &sent(packages)))?)
    }

    fn key_package(&self, _core: &str, member: &Member) -> Result<Option<Vec<u8>>, ServerError> {
        self.count(Request::KeyPackage)?;
        let package = self.ask(|session, tx| session.key_package(tx, &sent(member)))?;
        self.wait(Request::KeyPackage);
        Ok(package)
    }

    fn post(&self, _core: &str, commit: &Commit) -> Result<Posted, ServerError> {
        self.count(Request::Post)?;
        self.wait(Request::Post);
        match self.will(Trouble::None) {
            Trouble::Lost(Request::Post) => return Err("no route".into()),
            Trouble::AnswerLost => {
                self.ask(|session, tx| session.post(tx, commit))?;
                return Err("timed out".into());
            }
            other => {
                self.will(other);
            }
        }
        Ok(sent(
            &self.ask(|session, tx| session.post(tx, &sent(commit)))?,
        ))
    }
}

#[test]
fn a_core_from_its_first_day() {
    for p256 in [false, true] {
        let server = Server::new();
        let device = |name: &str| match p256 {
            true => {
                let key = p256::SigningKey::generate().unwrap();
                server.device_with(name, key)
            }
            false => server.device(name),
        };
        let (emily, ben, cat) = (device("emily/pc"), device("ben/pc"), device("cat/pc"));
        emily.keys.create(CORE).unwrap();
        // The first answer was lost.
        for _ in 0..2 {
            emily.line.ask(|session, tx| session.start(tx)).unwrap();
        }
        assert_together(&server, &[&emily]);
        let taken = ben.line.ask(|session, tx| session.start(tx));
        assert!(matches!(taken, Err(server::Error::Refused(_))));

        // Ben cannot be added before his device has asked, and until he is, he
        // waits.
        assert!(matches!(emily.add(&ben), Err(Error::NoKeyPackage)));
        assert!(ben.sync().is_empty());
        assert!(matches!(ben.keys.epoch(CORE), Err(Error::NotAMember)));
        let changes = emily.add(&ben).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].added, [ben.keys.member()]);
        assert_eq!(ben.sync()[0].by, emily.keys.member());
        assert_together(&server, &[&emily, &ben]);

        // Ben may add as well, and a second time changes nothing.
        cat.sync();
        assert_eq!(ben.add(&cat).unwrap().len(), 1);
        assert!(ben.add(&cat).unwrap().is_empty());
        assert_eq!((emily.sync().len(), cat.sync().len()), (1, 1));
        assert_together(&server, &[&emily, &ben, &cat]);

        // Nothing new is one request.
        let before = cat.line.requests();
        assert!(cat.sync().is_empty());
        assert_eq!(cat.line.requests(), {
            let [fetches, others @ ..] = before;
            [fetches + 1, others[0], others[1], others[2]]
        });

        assert_eq!(emily.remove(&cat).unwrap()[0].removed, [cat.keys.member()]);
        assert_eq!(cat.sync()[0].removed, [cat.keys.member()]);
        assert!(matches!(cat.keys.epoch(CORE), Err(Error::Removed)));
        assert!(cat.sync().is_empty());
        ben.sync();
        assert_together(&server, &[&emily, &ben]);
        // She is let in again without doing anything.
        ben.add(&cat).unwrap();
        cat.sync();
        emily.sync();
        assert_together(&server, &[&emily, &ben, &cat]);
    }
}

#[test]
fn of_two_commits_at_once_one_wins_and_the_other_is_made_again() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    megan.sync();

    // Both are at epoch 2 when they make theirs. Emily's arrives first.
    let (emily, dan) = (Arc::new(emily), Arc::new(dan));
    ben.line.meanwhile(Request::Post, {
        let (emily, dan) = (emily.clone(), dan.clone());
        move || assert_eq!(emily.add(&dan).unwrap()[0].epoch, 3)
    });
    let changes = ben.add(&megan).unwrap();
    let what: Vec<_> = changes
        .iter()
        .map(|c| (c.epoch, &*c.added[0].name))
        .collect();
    assert_eq!(what, [(3, "dan/pc"), (4, "megan/pc")]);
    // One key package was enough for Ben's two attempts.
    assert_eq!(ben.line.requests()[2..], [1, 2]);

    for device in [&emily, &cat, &dan, &megan] {
        device.sync();
    }
    assert_together(&server, &[&emily, &ben, &cat, &dan, &megan]);
}

/// Somebody who is not a member was given a key by other means, and must not have the
/// next one.
#[test]
fn the_next_key_for_the_same_members() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let changes = ben.renew().unwrap();
    assert_eq!((changes.len(), changes[0].epoch), (1, 3));
    assert_eq!(changes[0].by, ben.keys.member());
    assert_eq!((&changes[0].added, &changes[0].removed), (&vec![], &vec![]));
    for device in [&emily, &cat] {
        assert_eq!(device.sync(), changes);
    }
    assert_together(&server, &[&emily, &ben, &cat]);
    assert_eq!(ben.wants(), []);
    // He is still a member to the server, whose last commit about him this is.
    let dan = server.device("dan/pc");
    ben.lets_in(&dan);
    emily.sync();
    cat.sync();

    // Another change comes first, and gives the core a new key as well.
    let (emily, cat) = (Arc::new(emily), Arc::new(cat));
    ben.line.meanwhile(Request::Post, {
        let (emily, cat) = (emily.clone(), cat.clone());
        move || assert_eq!(emily.remove(&cat).unwrap()[0].epoch, 5)
    });
    let changes = ben.renew().unwrap();
    assert_eq!((changes.len(), server.epoch()), (1, Some(5)));
    assert_eq!(ben.wants(), []);
    dan.sync();
    assert_together(&server, &[&emily, &ben, &dan]);

    // The answer is lost, or the request.
    for (trouble, epoch) in [(Trouble::AnswerLost, 6), (Trouble::Lost(Request::Post), 7)] {
        ben.line.will(trouble);
        assert!(matches!(ben.renew(), Err(Error::Server(_))));
        ben.sync();
        assert_eq!((server.epoch(), ben.epoch()), (Some(epoch), epoch));
    }
}

/// A change is not made for somebody who does not want it any more by the time it could
/// be: whoever was to be added has been removed since, say.
#[test]
fn a_change_nobody_wants_any_more_is_given_up() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    let adds = Op::Add(dan.keys.member());
    let unwanted = |is: bool| {
        *server.team.unwanted.write().unwrap() = Vec::from_iter(is.then(|| adds.clone()));
    };
    let nothing = |device: &Device| {
        assert_eq!(device.keys.pending(CORE).unwrap(), None);
        assert_eq!((device.wants(), server.epoch()), (vec![], Some(2)));
    };
    unwanted(true);
    assert!(matches!(ben.add(&dan), Err(Error::Overtaken)));
    nothing(&ben);

    // Its commit was made, and did not arrive.
    unwanted(false);
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.add(&dan), Err(Error::Server(_))));
    unwanted(true);
    assert!(ben.sync().is_empty());
    nothing(&ben);

    // It arrived, and only the answer did not. That is where the core is now.
    unwanted(false);
    ben.line.will(Trouble::AnswerLost);
    assert!(matches!(ben.add(&dan), Err(Error::Server(_))));
    unwanted(true);
    assert_eq!(ben.sync().len(), 1);
    assert_eq!((ben.epoch(), ben.wants()), (3, vec![]));

    // Somebody else's change comes between the commit and its turn.
    let megan = server.device("megan/pc");
    megan.sync();
    let (emily, team) = (Arc::new(emily), server.team.clone());
    emily.sync();
    ben.line.meanwhile(Request::Post, {
        let (emily, cat, op) = (emily.clone(), cat, Op::Add(megan.keys.member()));
        move || {
            emily.remove(&cat).unwrap();
            team.unwanted.write().unwrap().push(op);
        }
    });
    assert!(matches!(ben.add(&megan), Err(Error::Overtaken)));
    assert_eq!((server.epoch(), ben.wants()), (Some(4), vec![]));
    dan.sync();
    assert_together(&server, &[&emily, &ben, &dan]);
}

/// The core's keys are made again under its name with something new after a `#`. What the
/// members left to be added with is for the core, so nobody has to be there.
#[test]
fn a_core_made_again_adds_its_members_with_what_they_left() {
    const AGAIN: &str = "acme/notes#7";
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let moves = |device: Device| Device {
        line: Line {
            core: AGAIN,
            ..Line::new(&server, device.keys.member())
        },
        ..device
    };
    let requests = ben.line.requests();
    let [emily, ben, cat] = [emily, ben, cat].map(moves);
    emily.keys.create(AGAIN).unwrap();
    emily.line.ask(|session, tx| session.start(tx)).unwrap();
    let mut db = server.connect();
    let tx = db.transaction().unwrap();
    server::delete_group(&tx, CORE).unwrap();
    tx.commit().unwrap();
    assert_eq!(server.epoch(), None);
    for new in [&ben, &cat] {
        let op = Op::Add(new.keys.member());
        assert_eq!(emily.client().change(AGAIN, &op).unwrap().len(), 1);
    }
    for (device, changes) in [(&ben, 2), (&cat, 1)] {
        assert_eq!(device.client().sync(AGAIN).unwrap().len(), changes);
        assert_eq!(device.keys.epoch(AGAIN).unwrap(), 2);
    }
    assert_eq!(ben.line.requests()[1], 0, "he left nothing new");
    assert_eq!(requests[1], 1);
    let key =
        |device: &Device, core: &str, epoch| *device.keys.core_key(core, epoch).unwrap().expose();
    assert_eq!(key(&ben, AGAIN, 0), key(&emily, AGAIN, 0));
    // It is another group, with keys of its own, and the first is still to be read.
    assert_ne!(key(&ben, AGAIN, 0), key(&ben, CORE, 0));
    assert_eq!(key(&ben, CORE, 0), key(&emily, CORE, 0));

    // A server that passes off the welcome of the one as the other's lets nobody in.
    let dan = server.device("dan/pc");
    dan.sync();
    let op = Op::Add(dan.keys.member());
    emily.client().change(AGAIN, &op).unwrap();
    server
        .connect()
        .execute("UPDATE mls_commits SET core = ?1", [CORE])
        .unwrap();
    match dan.client().sync(CORE) {
        Err(Error::Invalid(why)) => assert!(why.contains("to another core"), "{why}"),
        other => panic!("{other:?}"),
    }

    let count = |db: &Connection, table: &str| -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        db.query_row(&sql, [], |row| row.get(0)).unwrap()
    };
    server
        .connect()
        .execute("UPDATE mls_commits SET core = ?1", [AGAIN])
        .unwrap();
    let mut db = server.connect();
    assert!(server::size(&db, AGAIN).unwrap() > 500);
    let tx = db.transaction().unwrap();
    server::delete_core(&tx, "acme/note").unwrap();
    assert!(count(&tx, "mls_commits") > 0 && count(&tx, "mls_key_packages") > 0);
    server::delete_core(&tx, CORE).unwrap();
    assert_eq!(count(&tx, "mls_commits"), 0);
    assert_eq!(count(&tx, "mls_key_packages"), 0);
}

/// Two copies of one device make a core at the same time. They have one name and one
/// key, and each has made a first key of its own.
#[test]
fn a_core_is_made_once_also_by_copies_of_one_device() {
    let server = Server::new();
    let seed = *ed25519::SigningKey::generate().unwrap().expose_seed();
    let key = || ed25519::SigningKey::from_seed(&seed).unwrap();
    let copies = [0; 2].map(|_| server.device_with("emily/laptop", key()));
    let starts = |device: &Device| {
        let print = device.keys.fingerprint(CORE).unwrap();
        device
            .line
            .ask(|session, tx| session.start_with(tx, &print))
    };
    for copy in &copies {
        copy.keys.create(CORE).unwrap();
    }
    for _ in 0..2 {
        starts(&copies[0]).unwrap();
    }
    let refused = starts(&copies[1]);
    assert!(matches!(refused, Err(server::Error::Refused(_))));
    let told = copies[1].client().sync(CORE);
    assert!(matches!(told, Err(Error::OutOfStep)));
    assert!(copies[0].sync().is_empty());
}

/// Four members, each on a connection of its own, add someone and remove them
/// again as fast as they can.
#[test]
fn everyone_at_once() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    emily.lets_in(&dan);
    let team = [&emily, &ben, &cat, &dan];
    let guests = ["gus/pc", "hal/pc", "ivy/pc", "joe/pc"].map(|name| server.device(name));
    guests.iter().for_each(|guest| {
        guest.sync();
    });
    std::thread::scope(|scope| {
        for (member, guest) in team.iter().zip(&guests) {
            scope.spawn(move || {
                member.add(guest).unwrap();
                member.remove(guest).unwrap();
                member.add(guest).unwrap();
            });
        }
    });
    let everyone: Vec<_> = team.into_iter().chain(&guests).collect();
    for device in &everyone {
        device.sync();
    }
    assert_eq!(server.epoch(), Some(3 + 4 * 3));
    assert_together(&server, &everyone);
}

#[test]
fn a_key_package_is_handed_out_once() {
    let server = Server::new();
    let (emily, ben, _cat) = server.three();
    let dan = server.device("dan/pc");
    let member = dan.keys.member();
    let take = |by: &Device| by.line.key_package(CORE, &member).unwrap();
    assert_eq!(take(&emily), None);

    let packages = dan.keys.key_packages(CORE, b"", 0).unwrap().unwrap();
    dan.line.publish(CORE, &packages).unwrap();
    let first = take(&emily).unwrap();
    assert_eq!(first, packages.one_time[0]);
    // Dan's device did not hear that the first request arrived, and sends it
    // again. That does not bring the first one back.
    dan.line.publish(CORE, &packages).unwrap();
    assert_eq!(take(&ben).unwrap(), packages.one_time[1]);
    // The last resort is for when there are no others, and stays.
    for by in [&emily, &ben, &emily] {
        assert_eq!(take(by).unwrap(), packages.last_resort);
    }

    // Dan's device sees that they are used up, and leaves others when they
    // have been there for an hour.
    dan.sync();
    assert_eq!(dan.line.requests()[1], 2);
    dan.ages(HOUR);
    dan.sync();
    assert_eq!(dan.line.requests()[1], 3);
    let fresh = take(&emily).unwrap();
    assert!(!packages.one_time.contains(&fresh) && fresh != packages.last_resort);
    dan.sync();
    assert_eq!(dan.line.requests()[1], 3);

    // Whoever kept the first and uses it twice makes a welcome that nobody can
    // open.
    let post = |commit: &Commit| {
        assert_eq!(emily.line.post(CORE, commit).unwrap(), Posted::Accepted);
        emily.sync();
    };
    post(
        &emily
            .keys
            .add_member(CORE, emily.epoch(), &member, &first)
            .unwrap(),
    );
    dan.sync();
    emily.remove(&dan).unwrap();
    dan.sync();
    post(
        &emily
            .keys
            .add_member(CORE, emily.epoch(), &member, &first)
            .unwrap(),
    );
    let refused = dan.client().sync(CORE);
    assert!(matches!(refused, Err(Error::Invalid(why)) if why.contains("no key package")));
    // Removed and added as it should be, he is in.
    emily.remove(&dan).unwrap();
    emily.add(&dan).unwrap();
    dan.sync();
    assert_eq!(dan.core_keys(), emily.core_keys());
}

/// Someone took all of Dan's key packages while his device was off.
#[test]
fn a_last_resort_serves_more_than_once() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    for _ in 0..5 {
        cat.line.key_package(CORE, &dan.keys.member()).unwrap();
    }
    emily.add(&dan).unwrap();
    emily.remove(&dan).unwrap();
    emily.add(&dan).unwrap();
    let published = dan.line.requests()[1];
    dan.ages(HOUR);
    dan.sync();
    // It was used, so there is a new one.
    assert_eq!(dan.line.requests()[1], published + 1);
    ben.sync();
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat, &dan]);

    // The same key gets him in after that too.
    emily.remove(&dan).unwrap();
    dan.sync();
    emily.add(&dan).unwrap();
    dan.sync();
    assert_eq!(dan.core_keys(), emily.core_keys());
}

/// Dan's device was off for months when it finds the welcome, and by then its
/// key packages are due for new ones.
#[test]
fn a_last_resort_opens_a_welcome_that_waited() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    for _ in 0..2 {
        cat.line.key_package(CORE, &dan.keys.member()).unwrap();
    }
    emily.add(&dan).unwrap();
    dan.ages(DAY * 95);
    let published = dan.line.requests()[1];
    assert_eq!(dan.sync().len(), 1);
    assert_eq!(dan.line.requests()[1], published + 1);
    ben.sync();
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat, &dan]);
}

/// Dan's device leaves new key packages for another core. Until it does so for
/// this one, the server hands out the old last resort.
#[test]
fn a_last_resort_outlives_new_key_packages_for_another_core() {
    const OTHER: &str = "acme/other";
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    let line = Line {
        core: OTHER,
        ..Line::new(&server, dan.keys.member())
    };
    let other = Client {
        keys: &dan.keys,
        server: &line,
        team: &*server.team,
    };
    other.sync(OTHER).unwrap();
    dan.sync();
    for _ in 0..2 {
        cat.line.key_package(CORE, &dan.keys.member()).unwrap();
    }
    dan.ages(DAY * 91);
    other.sync(OTHER).unwrap();
    assert_eq!((line.requests()[1], dan.line.requests()[1]), (2, 1));

    emily.add(&dan).unwrap();
    assert_eq!(dan.sync().len(), 1);
    ben.sync();
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat, &dan]);
}

#[test]
fn commits_are_applied_in_order_however_they_come() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    emily.add(&dan).unwrap();
    emily.remove(&cat).unwrap();
    emily.lets_in(&megan);
    emily.remove(&dan).unwrap();

    // Ben gets 6, 5, 3, 6, 5, 3 and then, when he asks again, 4 to 6.
    ben.line.will(Trouble::Shuffled);
    let fetches = ben.line.requests()[0];
    let changes = ben.sync();
    let epochs: Vec<_> = changes.iter().map(|change| change.epoch).collect();
    assert_eq!(epochs, [3, 4, 5, 6]);
    assert_eq!(ben.line.requests()[0], fetches + 2);
    megan.sync();
    assert_together(&server, &[&emily, &ben, &megan]);

    // The one who joins gets the same treatment. Dan was added at 3 and removed
    // at 6, and is added again at 7: the welcome is for that.
    emily.add(&dan).unwrap();
    emily.remove(&ben).unwrap();
    emily.add(&ben).unwrap();
    dan.line.will(Trouble::Shuffled);
    let epochs: Vec<_> = dan.sync().iter().map(|change| change.epoch).collect();
    assert_eq!(epochs, [7, 8, 9]);

    // Cat was offline for all of it, and learns that she was removed.
    let changes = cat.sync();
    assert_eq!(changes.last().unwrap().removed, [cat.keys.member()]);
    assert!(matches!(cat.keys.epoch(CORE), Err(Error::Removed)));

    // A server that keeps something back does not keep a device asking.
    megan.line.will(Trouble::Withheld);
    assert!(matches!(megan.client().sync(CORE), Err(Error::LeftBehind)));
    megan.line.will(Trouble::None);
    ben.sync();
    megan.sync();
    assert_together(&server, &[&emily, &ben, &dan, &megan]);
}

#[test]
fn a_removed_members_commits_are_refused() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    megan.sync();
    // Cat and Ben each have a commit from before that has not arrived.
    let early = [&cat, &ben].map(|device| {
        device.line.will(Trouble::Lost(Request::Post));
        assert!(matches!(device.add(&dan), Err(Error::Server(_))));
        device.keys.pending(CORE).unwrap().unwrap()
    });
    emily.remove(&cat).unwrap();

    // Ben only came too late, and is told where the core is. Cat is out.
    let stale = Posted::Stale { current: 3 };
    assert_eq!(ben.line.post(CORE, &early[1]).unwrap(), stale);
    let refused = |posted: Posted, why: &str| match posted {
        Posted::Refused { why: text } => assert!(text.contains(why), "{text}"),
        other => panic!("{other:?}"),
    };
    refused(cat.line.post(CORE, &early[0]).unwrap(), "not a member");
    // Whatever epoch she says it is for.
    let later = Commit {
        epoch: 4,
        ..early[0].clone()
    };
    refused(cat.line.post(CORE, &later).unwrap(), "not a member");
    // Nor does she get anyone's key packages, or anything from later.
    let package = cat.line.key_package(CORE, &megan.keys.member());
    assert!(package.unwrap_err().to_string().contains("not a member"));
    emily.add(&megan).unwrap();
    for (at, commits) in [(None, 0), (Some(1), 2), (Some(2), 1), (Some(3), 0)] {
        let news = cat.line.fetch(CORE, at).unwrap();
        assert_eq!((news.epoch, news.commits.len()), (None, commits));
        assert!(news.commits.iter().all(|commit| commit.epoch <= 3));
    }
    // She could count the later epochs by their fingerprints. Those of the
    // epochs she was there for are how her device sees where it is.
    let fingerprint = |device: &Device, at| device.line.fetch(CORE, Some(at)).unwrap().fingerprint;
    assert_eq!(server.epoch(), Some(4));
    for at in 1..=5 {
        assert_eq!(fingerprint(&cat, at).is_some(), at < 3, "{at}");
        assert_eq!(fingerprint(&emily, at).is_some(), at < 5, "{at}");
    }

    // Her device finds out, and sends nothing any more.
    let posts = cat.line.requests()[3];
    let changes = cat.sync();
    assert_eq!(changes[0].removed, [cat.keys.member()]);
    assert!(matches!(cat.add(&dan), Err(Error::Removed)));
    assert_eq!(cat.line.requests()[3], posts);
    // Ben's makes its change after all.
    ben.sync();
    for device in [&emily, &dan, &megan] {
        device.sync();
    }
    assert_together(&server, &[&emily, &ben, &dan, &megan]);
}

#[test]
fn a_change_survives_a_lost_request_or_answer() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    megan.sync();

    // It arrived, and is not made twice.
    ben.line.will(Trouble::AnswerLost);
    assert!(matches!(ben.add(&dan), Err(Error::Server(_))));
    assert_eq!(server.epoch(), Some(3));
    assert_eq!(ben.sync()[0].added, [dan.keys.member()]);
    assert_eq!(ben.keys.pending(CORE).unwrap(), None);
    dan.sync();

    // It did not arrive.
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.remove(&cat), Err(Error::Server(_))));
    assert_eq!(server.epoch(), Some(3));
    assert_eq!(ben.sync()[0].removed, [cat.keys.member()]);
    assert_eq!(server.epoch(), Some(4));

    // It did not, and meanwhile someone else's did.
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.remove(&dan), Err(Error::Server(_))));
    emily.add(&megan).unwrap();
    let changes = ben.sync();
    assert_eq!(changes[0].added, [megan.keys.member()]);
    assert_eq!(changes[1].removed, [dan.keys.member()]);

    // A new change of the same device waits for the old one.
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.add(&cat), Err(Error::Server(_))));
    let changes = ben.add(&dan).unwrap();
    let added: Vec<_> = changes.iter().map(|c| c.added[0].name.as_str()).collect();
    assert_eq!(added, ["cat/pc", "dan/pc"]);
    for device in [&emily, &cat, &dan, &megan] {
        device.sync();
    }
    assert_together(&server, &[&emily, &ben, &cat, &dan, &megan]);
}

/// Ben's first attempt is lost on the way, Emily's commit takes its epoch, and
/// then something goes wrong again. What he asked for is still known.
#[test]
fn a_change_survives_losing_its_turn_and_then_a_request() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    let (gus, hal) = (server.device("gus/pc"), server.device("hal/pc"));
    for device in [&dan, &megan, &gus, &hal] {
        device.sync();
    }
    let loses = |changed: Result<Vec<Change>, Error>| {
        assert!(matches!(changed, Err(Error::Server(_))));
    };

    // He has Dan's key package already, and needs no other.
    ben.line.will(Trouble::Lost(Request::Post));
    loses(ben.add(&dan));
    emily.add(&megan).unwrap();
    ben.line.will(Trouble::Lost(Request::KeyPackage));
    let changes = ben.sync();
    assert_eq!(changes[0].added, [megan.keys.member()]);
    assert_eq!(changes[1].added, [dan.keys.member()]);
    assert_eq!(ben.wants(), []);

    // His process ends right after it applied Emily's.
    ben.line.will(Trouble::Lost(Request::Post));
    loses(ben.remove(&cat));
    emily.add(&gus).unwrap();
    let news = ben.line.fetch(CORE, Some(4)).unwrap();
    ben.keys
        .process(CORE, &news.commits[0], &|_: &Change| true)
        .unwrap();
    assert_eq!(ben.keys.pending(CORE).unwrap(), None);
    assert_eq!(ben.wants(), [Op::Remove(cat.keys.member())]);
    assert_eq!(ben.sync()[0].removed, [cat.keys.member()]);
    assert_eq!(ben.wants(), []);

    // The second request for commits is lost, when he has applied one of two.
    ben.line.will(Trouble::Lost(Request::Post));
    loses(ben.remove(&gus));
    emily.add(&hal).unwrap();
    emily.remove(&megan).unwrap();
    let ben = Arc::new(ben);
    ben.line.will(Trouble::Shuffled);
    ben.line.meanwhile(Request::Fetch, {
        let ben = ben.clone();
        move || {
            ben.line.will(Trouble::Lost(Request::Fetch));
        }
    });
    let at = ben.epoch();
    loses(ben.client().sync(CORE));
    assert_eq!((ben.epoch(), server.epoch()), (at + 1, Some(at + 2)));
    assert_eq!(ben.sync()[1].removed, [gus.keys.member()]);

    for device in [&emily, &dan, &hal] {
        device.sync();
    }
    assert_together(&server, &[&emily, &ben, &dan, &hal]);
}

/// A change that lost its turn is made with the key package it had. If that
/// ran out in the meantime, it is not tried for ever.
#[test]
fn a_change_that_cannot_be_made_any_more_is_given_up() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    megan.sync();
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.add(&dan), Err(Error::Server(_))));
    // Emily's commit comes first, and then the team no longer knows Dan.
    emily.add(&megan).unwrap();
    let dans = dan.keys.member();
    let mut known = server.team.known.write().unwrap();
    known.retain(|member| *member != dans);
    drop(known);
    let error = ben.client().sync(CORE).unwrap_err();
    assert!(matches!(error, Error::Credential { name, .. } if name == "dan/pc"));
    assert_eq!((ben.epoch(), ben.wants()), (3, vec![]));
    assert!(ben.sync().is_empty());
    cat.sync();
    megan.sync();
    assert_together(&server, &[&emily, &ben, &cat, &megan]);
}

#[test]
fn a_change_others_made_or_undid_is_not_made_again() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    // Ben's request is lost, and Emily does the same.
    ben.line.will(Trouble::Lost(Request::Post));
    ben.add(&dan).unwrap_err();
    emily.add(&dan).unwrap();
    assert_eq!(ben.sync().len(), 1);
    assert_eq!(server.epoch(), Some(3));

    // Emily removes Dan. Ben wanted that too, and then she changed her mind.
    ben.line.will(Trouble::Lost(Request::Post));
    ben.remove(&dan).unwrap_err();
    emily.remove(&dan).unwrap();
    emily.add(&dan).unwrap();
    assert!(matches!(ben.client().sync(CORE), Err(Error::Overtaken)));
    assert_eq!((server.epoch(), ben.wants()), (Some(5), vec![]));
    // He is up to date, and if he still wants it he says so.
    assert!(ben.sync().is_empty());
    ben.remove(&dan).unwrap();
    emily.sync();
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat]);
}

#[test]
fn a_key_is_its_owners_alone() {
    let server = Server::new();
    let (emily, ben, _cat) = server.three();
    let open = |caller: &str, member: &Member| {
        let opened = Session::open(&*server.team, CORE, &caller.to_string(), member);
        opened.map(|_| ()).map_err(|error| error.to_string())
    };
    open("emily", &emily.keys.member()).unwrap();
    let error = open("ben", &emily.keys.member()).unwrap_err();
    assert_eq!(error, "the key is another's");
    // Her name with his key is nobody.
    let mixed = Member {
        name: emily.keys.member().name,
        key: ben.keys.member().key,
    };
    assert_eq!(open("emily", &mixed).unwrap_err(), "no such device");
    assert_eq!(open("ben", &mixed).unwrap_err(), "no such device");
}

/// Both sides ask the team, so either is enough to stop a change.
#[test]
fn the_team_decides_on_the_server_and_on_every_device() {
    let server = Server::new();
    let (emily, mut ben, mut cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    // Ben may only read. His device does not even make the change.
    server.team.readers.write().unwrap().push(("ben", 3));
    let package = emily.line.key_package(CORE, &dan.keys.member()).unwrap();
    let posts = ben.line.requests()[3];
    assert!(matches!(ben.add(&dan), Err(Error::Refused)));
    assert_eq!(ben.line.requests()[3], posts);
    let packages = ben.line.key_package(CORE, &dan.keys.member());
    assert!(packages.unwrap_err().to_string().contains("may not"));

    // One that was tampered with does, and the server refuses it.
    let lax = server.team.lax();
    ben.team = lax.clone();
    let commit = ben
        .keys
        .add_member(CORE, ben.epoch(), &dan.keys.member(), &package.unwrap());
    let commit = commit.unwrap();
    let error = ben.client().sync(CORE).unwrap_err();
    assert!(matches!(&error, Error::Server(why) if why.to_string().contains("may not")));
    // The device is not left with a commit that will never be taken.
    assert_eq!(ben.keys.pending(CORE).unwrap(), None);
    assert_eq!(ben.wants(), []);
    assert_eq!(server.epoch(), Some(2));

    // A server that was tampered with takes it, and no other device does.
    ben.line.team = lax.clone();
    assert_eq!(ben.line.post(CORE, &commit).unwrap(), Posted::Accepted);
    assert!(matches!(emily.client().sync(CORE), Err(Error::Refused)));
    assert!(matches!(dan.client().sync(CORE), Err(Error::Refused)));
    assert_eq!(emily.epoch(), 2);
    assert!(matches!(dan.keys.epoch(CORE), Err(Error::NotAMember)));
    // The same for someone nobody knows, and the device says who.
    server.team.readers.write().unwrap().clear();
    let without_dan = server.team.known.read().unwrap()[..3].to_vec();
    cat.team = Arc::new(Team {
        known: without_dan.into(),
        ..Team::default()
    });
    match cat.client().sync(CORE) {
        Err(Error::Credential { name, why }) => {
            assert_eq!((&*name, &*why), ("dan/pc", "no such device"));
        }
        other => panic!("{other:?}"),
    }
}

/// Ben may add his own devices and nobody else's. He adds Dan, and the server,
/// which is in on it, says that he added his phone.
#[test]
fn a_right_is_to_what_was_done_and_not_to_what_the_server_says() {
    let server = Server::new();
    let (emily, mut ben, _cat) = server.three();
    let (dan, phone) = (server.device("dan/pc"), server.device("ben/phone"));
    dan.sync();
    server.team.own_only.write().unwrap().push("ben");
    ben.lets_in(&phone);
    emily.sync();
    assert!(matches!(ben.add(&dan), Err(Error::Refused)));

    let package = emily.line.key_package(CORE, &dan.keys.member()).unwrap();
    ben.line.team = server.team.lax();
    let commit = ben
        .keys
        .add_member(CORE, ben.epoch(), &dan.keys.member(), &package.unwrap());
    let posted = ben.line.post(CORE, &commit.unwrap()).unwrap();
    assert_eq!(posted, Posted::Accepted);
    for device in [&emily, &dan] {
        assert!(matches!(device.client().sync(CORE), Err(Error::Refused)));
        *device.line.says.lock().unwrap() = Some(Op::Add(phone.keys.member()));
        match device.client().sync(CORE) {
            Err(Error::Invalid(why)) => assert!(why.contains("does not do what it says"), "{why}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(emily.epoch(), 3);
    assert!(matches!(dan.keys.epoch(CORE), Err(Error::NotAMember)));
}

/// Cat's device was off while Ben made a change, lost the right to, and left.
#[test]
fn a_right_ends_with_an_epoch_for_everyone() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    ben.add(&dan).unwrap();
    server.team.readers.write().unwrap().push(("ben", 4));
    assert!(matches!(ben.remove(&dan), Err(Error::Refused)));
    emily.remove(&ben).unwrap();
    assert_eq!(cat.sync().len(), 2);
    dan.sync();
    assert_together(&server, &[&emily, &cat, &dan]);
}

/// Each with its own idea of where the device is.
#[test]
fn processes_of_one_device_share_the_work() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let guests = ["gus/pc", "hal/pc", "ivy/pc"].map(|name| server.device(name));
    guests.iter().for_each(|guest| {
        guest.sync();
    });
    let dans: [_; 3] = server.processes("dan/pc");
    dans[0].sync();
    emily.add(&dans[0]).unwrap();
    std::thread::scope(|scope| {
        for (process, guest) in dans.iter().zip(&guests) {
            scope.spawn(move || {
                // They join, then one adds a guest while another adds its own.
                process.sync();
                process.add(guest).unwrap();
                process.remove(guest).unwrap();
                process.add(guest).unwrap();
            });
        }
    });
    let everyone: Vec<_> = [&emily, &ben, &cat, &*dans[0]]
        .into_iter()
        .chain(&guests)
        .collect();
    for device in &everyone {
        device.sync();
    }
    assert_eq!(server.epoch(), Some(3 + 3 * 3));
    assert_together(&server, &everyone);
}

/// Ben added Dan, and Emily removed him. One of Ben's processes hears both while
/// the other waits for the server. That one finds the device further on and
/// nothing left to apply, and must not take it that nothing happened.
#[test]
fn a_member_removed_while_a_process_waited_stays_out() {
    let server = Server::new();
    let (emily, [daemon, hook], dan) = server.two_processes();
    daemon.line.will(Trouble::AnswerLost);
    assert!(matches!(daemon.add(&dan), Err(Error::Server(_))));
    emily.remove(&dan).unwrap();
    hook.line.meanwhile(Request::Fetch, move || {
        let told = daemon.client().sync(CORE);
        assert!(matches!(told, Err(Error::Overtaken)));
    });
    // Ben has been told, so the hook has nothing to say.
    assert!(hook.sync().is_empty());
    assert_eq!(server.epoch(), Some(3));
    assert_together(&server, &[&emily, &hook]);

    // The one that asks for the change is told itself, wherever it waited.
    for during in [Request::KeyPackage, Request::Post] {
        let server = Server::new();
        let (emily, [daemon, hook], dan) = server.two_processes();
        let (emilys, dans) = (emily.clone(), dan.clone());
        hook.line.meanwhile(during, move || {
            daemon.add(&dans).unwrap();
            emilys.remove(&dans).unwrap();
            daemon.sync();
        });
        assert!(matches!(hook.add(&dan), Err(Error::Overtaken)));
        assert_eq!(server.epoch(), Some(3), "{during:?}");
        assert_together(&server, &[&emily, &hook]);
        // If Ben wants it all the same, he says so.
        hook.add(&dan).unwrap();
        emily.sync();
        dan.sync();
        assert_together(&server, &[&emily, &hook, &dan]);
    }
}

/// The daemon finishes a change, and then Ben has it make the opposite. The
/// hook knows of the first alone. Nobody else decided anything, so there is
/// nothing to complain of, even if the hook is who hears that the second is
/// made.
#[test]
fn a_change_the_same_device_undid_is_not_made_again() {
    for heard in [true, false] {
        let server = Server::new();
        let (emily, [daemon, hook], dan) = server.two_processes();
        daemon.line.will(Trouble::Lost(Request::Post));
        assert!(matches!(daemon.add(&dan), Err(Error::Server(_))));
        hook.line.meanwhile(Request::Fetch, move || {
            assert_eq!(daemon.sync()[0].added, [dan.keys.member()]);
            if !heard {
                daemon.line.will(Trouble::AnswerLost);
            }
            assert_eq!(daemon.remove(&dan).is_ok(), heard);
        });
        assert_eq!(hook.sync().len(), usize::from(!heard));
        assert_eq!(server.epoch(), Some(3));
        emily.sync();
        assert_together(&server, &[&emily, &hook]);
    }
}

/// Emily took Dan out again, and Ben's device for a while. It joins without
/// hearing what was done before, so it neither puts Dan back nor drops the
/// change without a word.
#[test]
fn a_device_that_was_added_again_does_not_make_an_old_change() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    ben.line.will(Trouble::AnswerLost);
    assert!(matches!(ben.add(&dan), Err(Error::Server(_))));
    emily.remove(&dan).unwrap();
    emily.remove(&ben).unwrap();
    emily.add(&ben).unwrap();
    assert!(matches!(ben.client().sync(CORE), Err(Error::Overtaken)));
    assert_eq!(server.epoch(), Some(6));
    assert!(ben.sync().is_empty());
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat]);
}

/// What another process applied is no reason not to make a change that it has
/// nothing to do with.
#[test]
fn a_change_is_made_on_top_of_what_another_process_applied() {
    let server = Server::new();
    let (emily, [daemon, hook], dan) = server.two_processes();
    let megan = Arc::new(server.device("megan/pc"));
    megan.sync();
    let (emilys, megans) = (emily.clone(), megan.clone());
    hook.line.meanwhile(Request::KeyPackage, move || {
        emilys.add(&megans).unwrap();
        assert_eq!(daemon.sync().len(), 1);
    });
    let changes = hook.add(&dan).unwrap();
    assert_eq!((changes.len(), changes[0].epoch), (1, 3));
    assert_eq!(hook.line.requests()[Request::KeyPackage as usize], 1);
    for device in [&emily, &dan, &megan] {
        device.sync();
    }
    assert_together(&server, &[&emily, &hook, &dan, &megan]);
}

/// A process has to ask what another one applied. The server can keep that
/// back or lie about it, and does not get Dan in with that.
#[test]
fn the_server_cannot_hide_a_removal_from_a_process() {
    for lies in [false, true] {
        let server = Server::new();
        let (emily, [daemon, hook], dan) = server.two_processes();
        match lies {
            true => {
                let other = Op::Add(server.device("megan/pc").keys.member());
                *hook.line.says.lock().unwrap() = Some(other);
            }
            false => {
                hook.line.will(Trouble::Withheld);
            }
        }
        let (emilys, dans) = (emily.clone(), dan.clone());
        hook.line.meanwhile(Request::KeyPackage, move || {
            daemon.add(&dans).unwrap();
            emilys.remove(&dans).unwrap();
            daemon.sync();
        });
        match hook.add(&dan) {
            Err(Error::History) => assert!(lies),
            Err(Error::Overtaken) => assert!(!lies),
            other => panic!("{other:?}"),
        }
        assert_eq!(server.epoch(), Some(3));
        assert_together(&server, &[&emily, &hook]);
    }
}

#[test]
fn what_is_not_a_commit_is_refused() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    let package = emily.line.key_package(CORE, &dan.keys.member()).unwrap();
    let good = emily
        .keys
        .add_member(CORE, 2, &dan.keys.member(), &package.unwrap());
    let good = good.unwrap();
    let with = |change: &dyn Fn(&mut Commit)| {
        let mut commit = good.clone();
        change(&mut commit);
        commit
    };
    let bad = [
        (with(&|c| c.commit = vec![]), "not an encrypted MLS commit"),
        (with(&|c| c.commit[3] = 1), "not an encrypted MLS commit"),
        (
            with(&|c| c.commit.resize(1 << 21, 0)),
            "not an encrypted MLS commit",
        ),
        (with(&|c| c.epoch = 4), "another epoch than it says"),
        (with(&|c| c.epoch = 0), "another epoch than it says"),
        (with(&|c| c.epoch = u64::MAX), "another epoch than it says"),
        // The last byte of the group's name.
        (with(&|c| c.commit[30] ^= 1), "an earlier core"),
        (with(&|c| c.history.truncate(60)), "cut short"),
        (with(&|c| c.history.clear()), "cut short"),
        (with(&|c| c.history.extend([0; 32])), "cut short"),
        (with(&|c| c.fingerprint.clear()), "cut short"),
        (with(&|c| c.welcome = None), "a welcome goes with"),
        (
            with(&|c| c.welcome = Some(vec![1; 40])),
            "a welcome goes with",
        ),
        (
            with(&|c| c.op = Op::Remove(ben.keys.member())),
            "a welcome goes with",
        ),
        (
            with(&|c| c.op = Op::Add(ben.keys.member())),
            "a member already",
        ),
        (
            with(&|c| c.op = Op::Renew(emily.keys.member())),
            "a welcome goes with",
        ),
    ];
    let removal = |member: &Device| {
        with(&|c| {
            c.op = Op::Remove(member.keys.member());
            c.welcome = None;
        })
    };
    let renewal = |member: &Device| {
        with(&|c| {
            c.op = Op::Renew(member.keys.member());
            c.welcome = None;
        })
    };
    let bad = bad.into_iter().chain([
        (removal(&emily), "cannot remove itself"),
        (removal(&dan), "no such member"),
        (renewal(&ben), "another member renews the key"),
    ]);
    for (commit, reason) in bad {
        match emily.line.post(CORE, &commit).unwrap() {
            Posted::Refused { why } => assert!(why.contains(reason), "{reason}: {why}"),
            other => panic!("{reason}: {other:?}"),
        }
    }
    // The last epoch there can be, in the message too: after the group, which
    // is 26 bytes and has its length before it.
    let absurd = with(&|c| {
        c.epoch = u64::MAX;
        c.commit[31..39].copy_from_slice(&(u64::MAX - 1).to_be_bytes());
    });
    assert_ne!(emily.line.post(CORE, &absurd).unwrap(), Posted::Accepted);
    assert!(emily
        .line
        .fetch(CORE, Some(u64::MAX))
        .unwrap()
        .commits
        .is_empty());

    let good_set = dan.keys.key_packages(CORE, b"", 0).unwrap().unwrap();
    type Spoil = fn(&mut KeyPackages);
    let spoils: [Spoil; 6] = [
        |p| p.set.clear(),
        |p| p.set = vec![1; 65],
        |p| p.last_resort.clear(),
        |p| p.last_resort.extend([0; 4096]),
        |p| p.one_time[0][3] = 3,
        |p| p.one_time = vec![p.one_time[0].clone(); 9],
    ];
    for spoil in spoils {
        let mut set = good_set.clone();
        spoil(&mut set);
        let error = dan.line.publish(CORE, &set).unwrap_err();
        assert!(error.to_string().contains("not valid"), "{error}");
    }

    // The good one is still taken, twice if need be.
    for _ in 0..2 {
        assert_eq!(emily.line.post(CORE, &good).unwrap(), Posted::Accepted);
    }
    for device in [&emily, &ben, &cat, &dan] {
        device.sync();
    }
    assert_together(&server, &[&emily, &ben, &cat, &dan]);
}

#[test]
fn a_welcome_waits_for_the_one_it_is_for() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    emily.add(&dan).unwrap();
    emily.remove(&cat).unwrap();
    let welcomes = |device: &Device, at| {
        let news = device.line.fetch(CORE, at).unwrap();
        let commits = news.commits.iter();
        commits.filter(|commit| commit.welcome.is_some()).count()
    };
    // Nobody else sees it, and Dan does for as long as he has not joined.
    assert_eq!((welcomes(&ben, Some(2)), welcomes(&emily, Some(2))), (0, 0));
    assert_eq!((welcomes(&dan, None), welcomes(&dan, None)), (1, 1));
    assert_eq!(dan.sync().len(), 2);
    assert_eq!(welcomes(&dan, Some(4)), 0);
    assert_eq!(welcomes(&dan, None), 0);

    // Megan's disk is new. The server cannot help her, and says so.
    let secret = ed25519::SigningKey::generate().unwrap();
    let seed = *secret.expose_seed();
    let megan = server.device_with("megan/pc", secret);
    emily.lets_in(&megan);
    megan.sync();
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let key = ed25519::SigningKey::from_seed(&seed).unwrap();
    let empty = Device {
        keys: OpenMls::open(dir.path(), "megan/pc", key).unwrap(),
        dir,
        ..megan
    };
    assert!(matches!(empty.client().sync(CORE), Err(Error::LeftBehind)));
    // Someone removes and adds her. The key packages she left before are of no
    // use to anyone, and she has replaced them already.
    emily.remove(&empty).unwrap();
    emily.add(&empty).unwrap();
    empty.sync();
    ben.sync();
    dan.sync();
    assert_together(&server, &[&emily, &ben, &dan, &empty]);
}

/// Ben's device posts what nobody can read. The owner has the server drop it.
#[test]
fn a_commit_nobody_can_apply_is_taken_back() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let mut commit = ben.keys.remove_member(CORE, 2, &cat.keys.member()).unwrap();
    *commit.commit.last_mut().unwrap() ^= 1;
    assert_eq!(ben.line.post(CORE, &commit).unwrap(), Posted::Accepted);
    for device in [&emily, &cat] {
        assert!(matches!(device.client().sync(CORE), Err(Error::Invalid(_))));
    }
    assert_eq!(server.members(), ["emily/laptop", "ben/pc"]);

    let mut db = server.connect();
    let tx = db.transaction().unwrap();
    server::rewind(&tx, CORE, 2).unwrap();
    server.team.readers.write().unwrap().push(("ben", 3));
    tx.commit().unwrap();
    emily.remove(&ben).unwrap();
    cat.sync();
    assert_together(&server, &[&emily, &cat]);
}

/// The server lost its last commits, or was made to drop them. Whoever had
/// applied them has a key of the same number as the others and not the same
/// key, which must not go unseen.
#[test]
fn a_device_ahead_of_the_server_is_told() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    emily.add(&dan).unwrap();
    cat.sync();
    server.rewind(2);

    let lost = |device: &Device| {
        assert!(matches!(device.client().sync(CORE), Err(Error::OutOfStep)));
    };
    lost(&cat);
    lost(&emily);
    // Ben was not there yet, and carries on from where the server is: Cat is
    // out at the epoch she believes to be in.
    ben.remove(&cat).unwrap();
    assert_eq!((cat.epoch(), ben.epoch()), (3, 3));
    assert_ne!(cat.core_keys()[3], ben.core_keys()[3]);
    lost(&cat);
    lost(&emily);
    assert!(matches!(cat.add(&dan), Err(Error::OutOfStep)));

    // They set it aside, and he lets them in again. What was written in the
    // epoch that is gone can still be read where it was.
    let gone = emily.core_keys()[3];
    for device in [&emily, &cat] {
        device.keys.set_aside(CORE).unwrap();
        ben.remove(device).unwrap();
        ben.add(device).unwrap();
        device.sync();
        assert_eq!(device.old(3), [gone]);
    }
    emily.sync();
    assert_together(&server, &[&emily, &ben, &cat]);
}

/// The server's database comes from an old backup, and every device is past
/// it. Each has the only keys there are to what was written since, and does as
/// the error says.
#[test]
fn no_key_is_lost_if_every_device_is_ahead_of_the_server() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    emily.lets_in(&dan);
    let devices = [&emily, &ben, &cat, &dan];
    for device in devices {
        device.sync();
    }
    let keys = emily.core_keys();
    assert_eq!(keys.len(), 4);

    // Ben is still a member there, and Cat and Dan are not.
    server.rewind(1);
    for device in devices {
        let error = device.client().sync(CORE).unwrap_err();
        assert!(matches!(error, Error::OutOfStep));
        let says = error.to_string();
        assert!(says.contains("Keep the keys") && says.contains("set the core aside"));
        assert!(!says.contains("forget"));
        // It has lost nothing by asking.
        assert_eq!(device.core_keys(), keys);
    }

    // Emily makes the core again.
    for device in devices {
        device.keys.set_aside(CORE).unwrap();
        assert!(matches!(device.keys.epoch(CORE), Err(Error::NotAMember)));
    }
    let mut db = server.connect();
    let tx = db.transaction().unwrap();
    server::delete_core(&tx, CORE).unwrap();
    tx.commit().unwrap();
    emily.keys.create(CORE).unwrap();
    emily.line.ask(|session, tx| session.start(tx)).unwrap();
    for device in [&ben, &cat, &dan] {
        emily.lets_in(device);
    }
    for device in devices {
        device.sync();
    }
    assert_together(&server, &devices);
    for device in devices {
        for (epoch, key) in keys.iter().enumerate() {
            assert_eq!(device.old(epoch as u64), [*key]);
            assert_ne!(device.core_keys()[epoch], *key);
        }
    }
}

/// Cat kept a copy of her directory from before she was removed. A server that
/// is in on it goes back to what it had then, and she lets Dan in there. He has
/// never seen the core, and his invitation is all that he can tell it by.
#[test]
fn a_removed_member_cannot_let_a_new_device_in() {
    for (reached, boasts) in [(0, false), (4, false), (4, true)] {
        let server = Server::new();
        let (emily, ben) = (server.core(), server.device("ben/pc"));
        emily.lets_in(&ben);
        let seed = *ed25519::SigningKey::generate().unwrap().expose_seed();
        let key = || ed25519::SigningKey::from_seed(&seed).unwrap();
        let cat = server.device_with("cat/pc", key());
        emily.lets_in(&cat);

        let crooked = server.crooked();
        let copy = crooked.process(Arc::new(tempfile::tempdir().unwrap()), "cat/pc", key());
        for file in cat.files() {
            std::fs::copy(&file, copy.dir.path().join(file.file_name().unwrap())).unwrap();
        }
        // Her rights end with epoch 4. The copy is from epoch 2, so what she
        // makes with it is from when she still had them.
        emily.lets_in(&server.device("megan/pc"));
        emily.remove(&cat).unwrap();
        server.team.readers.write().unwrap().push(("cat", 4));

        // Dan is invited after that.
        let dan = server.device("dan/pc");
        crooked.team.known.write().unwrap().push(dan.keys.member());
        let believes = Arc::new(Team {
            readers: server.team.readers.read().unwrap().clone().into(),
            reached: reached.into(),
            ..Team::default()
        });
        *believes.known.write().unwrap() = server.team.known.read().unwrap().clone();
        let dan = dan.moved(&crooked, believes.clone());
        assert!(dan.sync().is_empty());
        copy.add(&dan).unwrap();
        assert_eq!(crooked.epoch(), Some(3));
        if boasts {
            dan.line.will(Trouble::Boasts(9));
        }
        let joined = dan.client().sync(CORE);
        if reached == 0 {
            // This is what the epoch in the invitation is for.
            joined.unwrap();
            let (epoch, key) = dan.client().sealing_key(CORE).unwrap();
            assert_eq!((epoch, *key.expose()), (3, copy.core_keys()[3]));
            continue;
        }

        // He does not join, or it takes a server that says it is further. Then
        // he sees that it is not, and has nothing to seal with.
        let sealing = dan.client().sealing_key(CORE);
        match boasts {
            false => {
                assert!(matches!(joined, Err(Error::OutOfStep)));
                assert!(matches!(sealing, Err(Error::NotAMember)));
            }
            true => {
                assert!(matches!(joined, Err(Error::LeftBehind)));
                assert!(matches!(sealing, Err(Error::NoKey(4))));
                dan.keys.set_aside(CORE).unwrap();
            }
        }
        // With an honest server he gets where he was invited to.
        let dan = dan.moved(&server, believes);
        emily.lets_in(&dan);
        assert_eq!(dan.core_keys(), emily.core_keys());
        let (epoch, key) = dan.client().sealing_key(CORE).unwrap();
        assert_eq!((epoch, *key.expose()), (5, emily.core_keys()[5]));
    }
}

/// The owner's record speaks of an epoch that the server hides.
#[test]
fn a_member_is_told_if_the_server_is_behind_the_record() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let crooked = server.crooked();
    emily.remove(&cat).unwrap();
    let ben = ben.moved(&crooked, server.team.clone());
    assert!(ben.sync().is_empty());
    *server.team.reached.write().unwrap() = 3;
    assert!(matches!(ben.client().sync(CORE), Err(Error::OutOfStep)));
    assert!(matches!(ben.remove(&cat), Err(Error::OutOfStep)));
    let sealing = ben.client().sealing_key(CORE);
    assert!(matches!(sealing, Err(Error::NoKey(3))));
    // Cat is out, and what she is told is that.
    assert_eq!(cat.sync()[0].removed, [cat.keys.member()]);

    let ben = ben.moved(&server, server.team.clone());
    ben.sync();
    assert_eq!(ben.client().sealing_key(CORE).unwrap().0, 3);
    assert_together(&server, &[&emily, &ben]);
}

/// The server takes no key packages from Ben, for whatever reason. He hears all
/// the same that Cat is out.
#[test]
fn key_packages_that_do_not_arrive_hold_nothing_up() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    ben.ages(DAY * 100);
    emily.remove(&cat).unwrap();
    let (files, asked) = (ben.files().len(), ben.line.requests());
    for _ in 0..3 {
        ben.line.will(Trouble::Lost(Request::Publish));
        let error = ben.client().sync(CORE).unwrap_err();
        assert!(matches!(error, Error::Server(why) if why.to_string() == "no route"));
        assert_eq!(ben.epoch(), 3);
    }
    // Nor does it keep him from a change of his own.
    ben.line.will(Trouble::Lost(Request::Publish));
    assert_eq!(ben.add(&dan).unwrap()[0].added, [dan.keys.member()]);

    // It is one set that he tries to leave each time, and then does.
    assert_eq!(ben.files().len(), files + 1);
    ben.sync();
    ben.sync();
    let publish = Request::Publish as usize;
    assert_eq!(ben.line.requests()[publish], asked[publish] + 5);
    assert_eq!(ben.files().len(), files + 1);
    emily.remove(&ben).unwrap();
    emily.add(&ben).unwrap();
    ben.sync();
    dan.sync();
    assert_together(&server, &[&emily, &ben, &dan]);
}

/// The server always says that it has none, so Ben's device leaves them at
/// every sync. It does not make new ones for that.
#[test]
fn a_server_that_says_it_has_no_key_packages_does_not_fill_the_disk() {
    let server = Server::new();
    let (emily, ben, _cat) = server.three();
    let files = ben.files().len();
    ben.line.will(Trouble::Emptied);
    for _ in 0..30 {
        ben.ages(HOUR * 2);
        ben.sync();
    }
    assert_eq!(ben.files().len(), files);
    ben.line.will(Trouble::None);
    emily.remove(&ben).unwrap();
    emily.add(&ben).unwrap();
    ben.sync();
    assert_eq!(ben.core_keys(), emily.core_keys());
}

/// Ben's right to change the members ends, and the server has not heard. It
/// would take what every device then refuses, and the core would be stuck.
#[test]
fn a_change_is_made_again_only_if_its_author_still_may() {
    let server = Server::new();
    let (emily, mut ben, cat) = server.three();
    let (dan, megan) = (server.device("dan/pc"), server.device("megan/pc"));
    dan.sync();
    megan.sync();
    ben.line.team = server.team.lax();

    // It ends in the epoch between his two attempts.
    server.team.readers.write().unwrap().push(("ben", 4));
    let (emily, dan) = (Arc::new(emily), Arc::new(dan));
    ben.line.meanwhile(Request::Post, {
        let (emily, dan) = (emily.clone(), dan.clone());
        move || assert_eq!(emily.add(&dan).unwrap()[0].epoch, 3)
    });
    assert!(matches!(ben.add(&megan), Err(Error::Refused)));
    assert_eq!((server.epoch(), ben.epoch()), (Some(3), 3));
    assert_eq!(
        (ben.keys.pending(CORE).unwrap(), ben.wants()),
        (None, vec![])
    );
    assert!(ben.sync().is_empty());

    // Or while a commit of his waits that did not arrive.
    let mut readers = server.team.readers.write().unwrap();
    *readers = vec![("ben", 5)];
    drop(readers);
    ben.line.will(Trouble::Lost(Request::Post));
    assert!(matches!(ben.add(&megan), Err(Error::Server(_))));
    *server.team.readers.write().unwrap() = vec![("ben", 4)];
    assert!(matches!(ben.client().sync(CORE), Err(Error::Refused)));
    assert_eq!(server.epoch(), Some(3));
    assert_eq!(
        (ben.keys.pending(CORE).unwrap(), ben.wants()),
        (None, vec![])
    );

    cat.sync();
    dan.sync();
    assert!(ben.sync().is_empty());
    assert_together(&server, &[&emily, &ben, &cat, &dan]);
}

/// The server took Ben's commit, and the record says that he had no right to
/// it any more. His device does not follow it either, so that it is where the
/// others are once the owner has it dropped.
#[test]
fn a_device_does_not_go_alone_where_its_commit_leads() {
    let server = Server::new();
    let (emily, mut ben, cat) = server.three();
    let megan = server.device("megan/pc");
    megan.sync();
    ben.line.team = server.team.lax();
    ben.line.will(Trouble::AnswerLost);
    assert!(matches!(ben.add(&megan), Err(Error::Server(_))));
    server.team.readers.write().unwrap().push(("ben", 3));
    for device in [&emily, &ben, &cat] {
        assert!(matches!(device.client().sync(CORE), Err(Error::Refused)));
        assert_eq!(device.epoch(), 2);
    }
    // It is in the server's log, so the device keeps it for now.
    assert!(ben.keys.pending(CORE).unwrap().is_some());

    server.rewind(2);
    emily.remove(&cat).unwrap();
    assert!(matches!(ben.client().sync(CORE), Err(Error::Refused)));
    assert_eq!(
        (ben.keys.pending(CORE).unwrap(), ben.wants()),
        (None, vec![])
    );
    assert!(ben.sync().is_empty());
    assert_together(&server, &[&emily, &ben]);
}

#[test]
fn a_core_made_again_does_not_take_commits_of_the_first() {
    let server = Server::new();
    let (emily, ben, _cat) = server.three();
    let old = emily
        .keys
        .remove_member(CORE, 2, &ben.keys.member())
        .unwrap();
    let mut db = server.connect();
    let tx = db.transaction().unwrap();
    server::delete_core(&tx, CORE).unwrap();
    tx.commit().unwrap();
    assert_eq!((server.epoch(), server.members().len()), (None, 0));
    let refused = |posted: Posted, reason: &str| {
        assert!(matches!(posted, Posted::Refused { why } if why.contains(reason)));
    };
    refused(emily.line.post(CORE, &old).unwrap(), "not a member");

    // Ben makes it again, adds Emily, and removes and adds Dan.
    ben.keys.forget(CORE).unwrap();
    ben.keys.create(CORE).unwrap();
    ben.line.ask(|session, tx| session.start(tx)).unwrap();
    let emilys = emily.keys.key_packages(CORE, b"", 0).unwrap();
    emily.line.publish(CORE, &emilys.unwrap()).unwrap();
    ben.add(&emily).unwrap();
    let dan = server.device("dan/pc");
    ben.lets_in(&dan);
    // Emily is a member at epoch 2 of both. Only the group tells them apart.
    assert_eq!((server.epoch(), emily.epoch()), (Some(2), 2));
    refused(emily.line.post(CORE, &old).unwrap(), "an earlier core");
    assert!(matches!(emily.client().sync(CORE), Err(Error::OutOfStep)));
}

/// More than the server gives at once.
#[test]
fn a_long_absence_is_caught_up_with() {
    let server = Server::new();
    let (emily, ben, cat) = server.three();
    let dan = server.device("dan/pc");
    dan.sync();
    for _ in 0..60 {
        emily.add(&dan).unwrap();
        emily.remove(&dan).unwrap();
    }
    let fetches = ben.line.requests()[0];
    assert_eq!(ben.sync().len(), 120);
    assert_eq!(ben.line.requests()[0], fetches + 2);
    cat.sync();
    assert_together(&server, &[&emily, &ben, &cat]);

    // The later commits have more keys to pass on, and an answer ends before it is too
    // long to be read.
    let sql = "UPDATE mls_commits SET message = CAST(message || zeroblob(?1) AS BLOB)";
    let before = server.epoch();
    for _ in 0..5 {
        emily.add(&dan).unwrap();
        emily.remove(&dan).unwrap();
    }
    server.connect().execute(sql, [400 << 10]).unwrap();
    let news = ben.line.fetch(CORE, before).unwrap();
    assert_eq!(news.commits.len(), 3);
}
