//! The modules of a company's server at work together: who signs in
//! (crag-principal), the team's keys (crag-mls), the company's own key
//! (crag-keys), the public list (crag-tlog), and what is destroyed and told
//! about it (crag-audit).
//!
//! It holds them to what they share. A device has one key, the one it signs its
//! entries with, and every module knows the device by it. A core is known by its
//! id. Whoever wires them into `crag serve` can start from here.

#[path = "../../crag-principal/tests/common/store.rs"]
#[allow(dead_code)]
mod devices;
#[path = "../../crag-keys/tests/store/mod.rs"]
mod entries;

use crag_audit::{page, Action as Did, Actor, Cursor, Entry, Event, Hold, Policy, Reader, Scope};
use crag_crypto::{aead, ed25519::SigningKey, encoding::hex, sha256, Domain, KeyStore, PublicKey};
use crag_keys::{EntryKeys, LocalKek, Place};
use crag_mls::server::{self as mls, Session};
use crag_mls::{
    AuthenticationService, Client, Commit, DeliveryService, GroupKeys, KeyPackages, Member, News,
    Op, OpenMls, Posted, ServerError,
};
use crag_principal::server::{
    join_token, Core, DeviceStore, Error, Fetch, Grant, JoinGrant, Organisation, Policies,
    Scope as Rights, Target, Verifier,
};
use crag_principal::{Action, DeviceLogin, Enrollment, Kind, Proof, TokenRequest};
use crag_tlog::log::{Log, MemStore};
use crag_tlog::note;
use entries::Folder;
use rusqlite::{Connection, Transaction};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const SERVER: &str = "https://crag.example";
const DAY: u64 = 86_400_000;

/// Stand for what the record signs and seals.
const NOTE: Domain = Domain::new("crag-audit/test-note/v1");
const LEAF: Domain = Domain::new("crag-audit/test-leaf/v1");

/// No device needs the network to be known.
struct Nowhere;

impl Fetch for Nowhere {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        panic!("{url} was asked for")
    }
}

struct Aws;

impl crag_aws::Transport for Aws {
    fn send(&self, _: &crag_aws::Request) -> Result<crag_aws::Response, crag_aws::Error> {
        panic!("AWS was asked")
    }
}

struct Server {
    verifier: Verifier,
    core: Core,
    devices: devices::Store,
    passes: SigningKey,
    /// The team's messages and the audit log.
    db: Mutex<Connection>,
}

impl Server {
    fn new() -> Server {
        let db = Connection::open_in_memory().unwrap();
        mls::create_tables(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE audit (id INTEGER PRIMARY KEY AUTOINCREMENT, core_id TEXT, event TEXT)",
        )
        .unwrap();
        Server {
            verifier: Verifier::new(SERVER, Nowhere),
            core: Core {
                // In the record it is the id of the core's first entry.
                id: hex(&[0x77; 32]),
                name: "acme/notes".into(),
                organisation: "acme".into(),
                personal: false,
            },
            devices: devices::Store::default(),
            passes: SigningKey::generate().unwrap(),
            db: Mutex::new(db),
        }
    }

    /// What an administrator hands to somebody with a new device.
    fn join_token(&self, role: &str) -> String {
        let (text, id) = join_token().unwrap();
        let grant = JoinGrant {
            scope: Rights {
                organisation: self.core.organisation.clone(),
                core: self.core.id.clone(),
                role: role.into(),
            },
            expires_at: SystemTime::now() + Duration::from_secs(600),
            needs_approval: false,
        };
        self.devices.add_grant(id, &grant);
        text
    }

    /// Rights in the core for a device that shows its key.
    fn grant(&self, key: &dyn KeyStore, actions: &[Action]) -> Result<Grant, Error> {
        let now = SystemTime::now();
        let challenge = self.verifier.challenge(now)?;
        let login = DeviceLogin::new(SERVER, &challenge, key).unwrap();
        let request = TokenRequest::new(&self.core.id, actions, &Proof::Device(login), None);
        let target = Target {
            core: &self.core,
            organisation: &Organisation::from_toml("")?,
            policies: &Policies::from_cedar("")?,
            devices: &self.devices,
            aws: &Aws,
            passes: Some(&self.passes.verifying_key()),
        };
        self.verifier.exchange(&target, &request, now)
    }

    fn log(&self, by: Actor, policies: &[String], what: Did) {
        let event = Event {
            at: milliseconds(),
            core: Some(self.core.name.clone()),
            by,
            from: None,
            what,
            policies: policies.to_vec(),
            refused: None,
        };
        let event = serde_json::to_string(&event).unwrap();
        let insert = "INSERT INTO audit (core_id, event) VALUES (?1, ?2)";
        let db = self.db.lock().unwrap();
        db.execute(insert, [&self.core.id, &event]).unwrap();
    }

    /// The audit feed, as the core's owner reads it.
    fn feed(&self) -> Vec<Value> {
        let db = self.db.lock().unwrap();
        let mut rows = db.prepare("SELECT id, event FROM audit").unwrap();
        let rows = rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
        let page = page(
            Cursor::default(),
            rows.unwrap().map(Result::unwrap),
            Reader::Owner,
        );
        let lines = page.unwrap().lines;
        let lines = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        lines.collect()
    }
}

fn milliseconds() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap().as_millis() as u64
}

/// Whose a key is, as the server knows it: the enrolled device's. What it may
/// do is what the rules granted whoever asks.
struct Enrolled<'a> {
    devices: &'a devices::Store,
    grant: &'a Grant,
}

impl AuthenticationService for Enrolled<'_> {
    type Principal = PublicKey;

    fn validate(&self, core: &str, member: &Member) -> Result<PublicKey, String> {
        let device = self.devices.device(&member.key);
        match device.map_err(|e| e.to_string())? {
            Some(d) if d.approved && d.scope.core == core && d.name == member.name => Ok(d.key),
            _ => Err("no such device".into()),
        }
    }

    fn may(&self, core: &str, _: u64, by: &PublicKey, _: &Op) -> bool {
        self.grant.core == core
            && self.grant.chain.enrolled_key() == Some(*by)
            && self.grant.rights.contains(&Action::Admin)
    }

    fn reached(&self, _: &str) -> u64 {
        0
    }
}

/// The same as a device knows it: from the record, where the core's owner
/// signed who is in it.
struct Signed {
    owner: PublicKey,
    members: Mutex<Vec<Member>>,
}

impl AuthenticationService for Signed {
    type Principal = PublicKey;

    fn validate(&self, _: &str, member: &Member) -> Result<PublicKey, String> {
        match self.members.lock().unwrap().contains(member) {
            true => Ok(member.key),
            false => Err("the owner has let in no such device".into()),
        }
    }

    fn may(&self, _: &str, _: u64, by: &PublicKey, _: &Op) -> bool {
        *by == self.owner
    }

    fn reached(&self, _: &str) -> u64 {
        0
    }
}

/// Requests of one device to the server, each with the grant it has.
struct Line<'a> {
    server: &'a Server,
    grant: Grant,
    member: Member,
}

impl Line<'_> {
    /// Who it is, for the audit log.
    fn actor(&self) -> Actor {
        Actor::Granted {
            label: Some(self.member.name.clone()),
            chain: self.grant.chain.clone(),
        }
    }

    fn ask<T>(
        &self,
        core: &str,
        request: impl FnOnce(&Session<Enrolled>, &Transaction) -> Result<T, mls::Error>,
    ) -> Result<T, ServerError> {
        let team = Enrolled {
            devices: &self.server.devices,
            grant: &self.grant,
        };
        let caller = self.grant.chain.enrolled_key().ok_or("not a device")?;
        let session = Session::open(&team, core, &caller, &self.member)?;
        let mut db = self.server.db.lock().unwrap();
        let tx = db.transaction()?;
        let answer = request(&session, &tx)?;
        tx.commit()?;
        Ok(answer)
    }
}

impl DeliveryService for Line<'_> {
    fn fetch(&self, core: &str, at: Option<u64>) -> Result<News, ServerError> {
        self.ask(core, |session, tx| session.fetch(tx, at))
    }

    fn publish(&self, core: &str, packages: &KeyPackages) -> Result<(), ServerError> {
        self.ask(core, |session, tx| session.publish(tx, packages))
    }

    fn key_package(&self, core: &str, member: &Member) -> Result<Option<Vec<u8>>, ServerError> {
        self.ask(core, |session, tx| session.key_package(tx, member))
    }

    fn post(&self, core: &str, commit: &Commit) -> Result<Posted, ServerError> {
        self.ask(core, |session, tx| session.post(tx, commit))
    }
}

/// A device: its one key, and its place in the team.
struct Laptop {
    key: Arc<SigningKey>,
    keys: OpenMls,
}

impl Laptop {
    fn new(folder: &Folder, server: &Server, name: &str, role: &str) -> Laptop {
        let key = Arc::new(SigningKey::generate().unwrap());
        let token = server.join_token(role);
        let request = Enrollment::new(SERVER, &token, name, &key).unwrap();
        let now = SystemTime::now();
        let device = server.verifier.enroll(&server.devices, &request, now);
        assert_eq!(device.unwrap().key, key.public_key());
        let keys = OpenMls::open(&folder.file(name), name, key.clone()).unwrap();
        Laptop { key, keys }
    }

    fn line<'a>(&self, server: &'a Server, actions: &[Action]) -> Line<'a> {
        Line {
            server,
            grant: server.grant(&self.key, actions).unwrap(),
            member: self.keys.member(),
        }
    }
}

#[test]
fn one_key_and_one_core_id_go_through_every_module() {
    let folder = Folder::new("together");
    let server = Server::new();
    let core = server.core.id.clone();
    let core = core.as_str();

    // Both enroll with the key their ledger signs with, and sign in with it.
    let emily = Laptop::new(&folder, &server, "emily-laptop", "owner");
    let josh = Laptop::new(&folder, &server, "josh-laptop", "writer");
    let emilys = emily.line(&server, &[Action::Admin]);
    let joshs = josh.line(&server, &[Action::Append]);
    assert_eq!(emilys.grant.policies, ["crag-owner"]);
    let refused = server.grant(&josh.key, &[Action::Admin]);
    assert!(matches!(refused, Err(Error::Denied { .. })));

    // Emily makes the core and lets Josh in. The server asks its rules, and each
    // device what Emily signed.
    let signed = Signed {
        owner: emily.key.public_key(),
        members: Mutex::new(vec![emily.keys.member(), josh.keys.member()]),
    };
    fn client<'a>(
        laptop: &'a Laptop,
        line: &'a Line,
        team: &'a Signed,
    ) -> Client<'a, Line<'a>, Signed> {
        Client {
            keys: &laptop.keys,
            server: line,
            team,
        }
    }
    let (emilys_client, joshs_client) = (
        client(&emily, &emilys, &signed),
        client(&josh, &joshs, &signed),
    );
    emily.keys.create(core).unwrap();
    emilys.ask(core, |session, tx| session.start(tx)).unwrap();
    joshs_client.sync(core).unwrap();
    let add = Op::Add(josh.keys.member());
    emilys_client.change(core, &add).unwrap();
    joshs_client.sync(core).unwrap();
    server.log(
        emilys.actor(),
        &emilys.grant.policies,
        Did::MemberAdd {
            member: "josh-laptop".into(),
            reads: false,
        },
    );
    // He may not let in anybody, and the server says so before any device.
    let sneak = joshs_client.change(core, &Op::Remove(emily.keys.member()));
    assert!(matches!(sneak, Err(crag_mls::Error::Refused)));

    // Josh writes a note. The server gets it sealed, and locks it once more
    // with the company's key.
    let (epoch, team_key) = joshs_client.sealing_key(core).unwrap();
    let aad = [core.as_bytes(), &epoch.to_be_bytes()];
    let note = b"Prices include tax.";
    let sealed = aead::Key::new(team_key.expose()).seal(NOTE, &aad, note);
    let sealed = sealed.unwrap();
    let id = sha256(NOTE.over(&[note]));
    let signature = josh.key.sign(NOTE.over(&[&id])).unwrap();
    let entry = hex(&id);
    let sealer = josh.key.public_key().to_string();
    let place = Place {
        core,
        entry: &entry,
        sealer: &sealer,
        version: 1,
    };
    let kek = LocalKek::open_or_create(&folder.file("kek")).unwrap();
    let entry_keys = EntryKeys::new(kek, Duration::from_secs(60));
    let mut store = entries::Store::open(&folder.file("serve.db")).unwrap();
    let locked = entry_keys.seal(&place, &sealed, SystemTime::now()).unwrap();
    assert!(store.save(&place, &locked).unwrap());

    // Its code goes on the public list of this core, which says nothing of it.
    let signer = note::Signer::new(
        &format!("crag.example/log/{core}"),
        SigningKey::generate().unwrap(),
    )
    .unwrap();
    let list_key = signer.verifier_key().clone();
    let log = Log::create(MemStore::default(), signer).unwrap();
    let leaf = sha256(LEAF.over(&[&id, &signature]));
    let (index, head) = log.append(&[&leaf]).unwrap();
    let push = Did::Push {
        entries: 1,
        bytes: locked.text.len() as u64,
    };
    let policies = &joshs.grant.policies;
    server.log(joshs.actor(), policies, push);

    // Emily's laptop gets it back and reads it.
    let handed_out = entry_keys.open(&place, &locked, SystemTime::now()).unwrap();
    let key = emily.keys.core_key(core, epoch).unwrap();
    let read = aead::Key::new(key.expose()).open(NOTE, &aad, handed_out.expose());
    assert_eq!(read.unwrap().expose(), note);
    let writer = josh.key.public_key();
    writer.verify(NOTE.over(&[&id]), &signature).unwrap();
    let listed = crag_tlog::Checkpoint::open(head.note.as_bytes(), &list_key).unwrap();
    let proof = log.inclusion_proof(index, listed.tree.size).unwrap();
    crag_tlog::verify_inclusion(&proof, index, &leaf, &listed.tree).unwrap();

    // Josh leaves. The next key is not his, and his key opens no door.
    emilys_client
        .change(core, &Op::Remove(josh.keys.member()))
        .unwrap();
    joshs_client.sync(core).unwrap();
    let removed = josh.keys.epoch(core);
    assert!(matches!(removed, Err(crag_mls::Error::Removed)));
    server
        .devices
        .tables()
        .unwrap()
        .devices
        .remove(&josh.key.public_key());
    let gone = server.grant(&josh.key, &[Action::Read]);
    assert_eq!(gone, Err(Error::NotEnrolled));

    // A hold on what his key signed keeps his note, however old it is.
    let known = Entry {
        received_at: Some(milliseconds() - 400 * DAY),
        writer_key: Some(writer),
        ..Entry::default()
    };
    let hold = Hold::new(
        Scope::WriterKey(writer),
        "Acme v. Initech",
        "Sarah Lopez",
        5,
    );
    let mut policy = Policy {
        keep_days: None,
        holds: vec![hold.unwrap()],
    };
    assert_eq!(policy.holding(&known).len(), 1);
    policy.holds.clear();
    assert!(policy.holding(&known).is_empty());

    // Without it the note is destroyed. The list still has its code.
    let owner = emily.key.public_key().to_string();
    let server_key = SigningKey::generate().unwrap();
    let gone = store.destroy_keys(
        &entry_keys,
        (core, &entry),
        &owner,
        &server_key,
        SystemTime::now(),
    );
    let [record] = &gone.unwrap()[..] else {
        panic!("one sealer, one record")
    };
    record.verify(&server_key.verifying_key()).unwrap();
    assert_eq!((record.core.as_str(), &record.sealer), (core, &sealer));
    assert!(
        !store.save(&place, &locked).unwrap(),
        "it does not come back"
    );
    crag_tlog::verify_inclusion(&proof, index, &leaf, &listed.tree).unwrap();
    // This time with the token she has from before she signed in with a proof.
    let member = Actor::Member {
        label: "emily-laptop".into(),
        key: Some(emily.key.public_key()),
        account: None,
        login: None,
    };
    server.log(member, &[], Did::EntriesDelete { entries: 1 });

    // Her team's tools see one Emily, however she came in, and which rule let
    // her.
    let [added, pushed, deleted] = &server.feed()[..] else {
        panic!("three events")
    };
    let uid = |event: &Value| event["actor"]["user"]["uid"].clone();
    assert_eq!(uid(added), owner.as_str());
    assert_eq!(uid(deleted), owner.as_str());
    assert_eq!(uid(pushed), sealer.as_str());
    let name = |event: &Value| event["actor"]["user"]["name"].clone();
    assert_eq!(
        [added, pushed, deleted].map(name),
        ["emily-laptop", "josh-laptop", "emily-laptop"]
    );
    assert_eq!(added["unmapped"]["policies"][0], "crag-owner");
    let links = emilys.grant.chain.links();
    assert_eq!(links[1].kind, Kind::Device);
    assert_eq!(added["unmapped"]["chain"][1]["subject"], owner.as_str());
}
