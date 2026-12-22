//! Cores of three and four members, with a server between them that keeps
//! commits in order and is trusted with nothing else.

use crag_crypto::{ed25519, p256};
use crag_mls::{Change, Commit, Error, GroupKeys, Member, Op, OpenMls};
use tempfile::TempDir;

const CORE: &str = "acme/notes";

#[derive(Clone, Copy, PartialEq)]
enum Suite {
    X25519,
    P256,
}

/// Runs a test in both cipher suites.
fn in_both_suites(test: impl Fn(Suite)) {
    test(Suite::X25519);
    test(Suite::P256);
}

/// A member's device: its directory, and its key as the caller stores it.
struct Device {
    dir: TempDir,
    name: &'static str,
    secret: Vec<u8>,
    suite: Suite,
    keys: OpenMls,
}

impl Device {
    fn new(suite: Suite, name: &'static str) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let secret = match suite {
            Suite::X25519 => {
                let key = ed25519::SigningKey::generate().unwrap();
                key.expose_seed().to_vec()
            }
            Suite::P256 => {
                let key = p256::SigningKey::generate().unwrap();
                key.expose_pkcs8().to_vec()
            }
        };
        let keys = open(&dir, name, suite, &secret);
        Device {
            dir,
            name,
            secret,
            suite,
            keys,
        }
    }

    /// What a new process starts from: the directory and the key.
    fn restart(&mut self) {
        self.keys = open(&self.dir, self.name, self.suite, &self.secret);
    }

    /// Applies every commit the server has and this device has not.
    fn sync(&self, server: &Server) -> Vec<Change> {
        let from = self.keys.epoch(CORE).unwrap() as usize;
        let mut changes = Vec::new();
        for commit in &server.commits[from..] {
            changes.push(self.keys.process(CORE, commit, &all).unwrap());
        }
        changes
    }

    fn join(&self, commit: &Commit) -> Result<Change, Error> {
        self.keys.join(CORE, commit, &all)
    }

    fn package(&self) -> Vec<u8> {
        self.package_for(CORE)
    }

    /// One it has not used yet.
    fn package_for(&self, core: &str) -> Vec<u8> {
        let set = self.keys.key_packages(core, b"", 0).unwrap();
        set.unwrap().one_time.remove(0)
    }

    /// The core keys of epochs 0 to `last`.
    fn core_keys(&self, last: u64) -> Vec<[u8; 32]> {
        (0..=last)
            .map(|epoch| *self.keys.core_key(CORE, epoch).unwrap().expose())
            .collect()
    }
}

fn open(dir: &TempDir, name: &str, suite: Suite, secret: &[u8]) -> OpenMls {
    let opened = match suite {
        Suite::X25519 => {
            let key = ed25519::SigningKey::from_seed(secret.try_into().unwrap());
            OpenMls::open(dir.path(), name, key.unwrap())
        }
        Suite::P256 => {
            let key = p256::SigningKey::from_pkcs8(secret);
            OpenMls::open(dir.path(), name, key.unwrap())
        }
    };
    opened.unwrap()
}

fn all(_: &Change) -> bool {
    true
}

/// One commit for each epoch, the first to arrive.
#[derive(Default)]
struct Server {
    commits: Vec<Commit>,
}

impl Server {
    fn accepts(&mut self, commit: &Commit) -> bool {
        let next = commit.epoch == self.commits.len() as u64 + 1;
        if next {
            self.commits.push(commit.clone());
        }
        next
    }
}

/// `by` adds `new` and everyone who is there already follows.
fn add(server: &mut Server, by: &Device, new: &Device, others: &[&Device]) -> Commit {
    let package = new.package();
    let at = by.keys.epoch(CORE).unwrap();
    let commit = by.keys.add_member(CORE, at, &new.keys.member(), &package);
    let commit = commit.unwrap();
    assert!(server.accepts(&commit));
    by.sync(server);
    others.iter().for_each(|device| {
        device.sync(server);
    });
    new.join(&commit).unwrap();
    commit
}

fn remove(server: &mut Server, by: &Device, old: &Device) -> Commit {
    let at = by.keys.epoch(CORE).unwrap();
    let commit = by.keys.remove_member(CORE, at, &old.keys.member()).unwrap();
    assert!(server.accepts(&commit));
    commit
}

fn names(members: &[Member]) -> Vec<&str> {
    members.iter().map(|member| member.name.as_str()).collect()
}

/// Emily starts the core and adds Ben, then Cat.
fn three(suite: Suite) -> (Server, Device, Device, Device) {
    let [emily, ben, cat] = ["emily", "ben", "cat"].map(|name| Device::new(suite, name));
    let mut server = Server::default();
    emily.keys.create(CORE).unwrap();
    add(&mut server, &emily, &ben, &[]);
    add(&mut server, &emily, &cat, &[&ben]);
    (server, emily, ben, cat)
}

#[test]
fn every_member_has_the_same_key_in_each_epoch() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        // Any member can add, not only the one who started the core.
        let dan = Device::new(suite, "dan");
        add(&mut server, &cat, &dan, &[&emily, &ben]);

        let keys = emily.core_keys(3);
        for device in [&emily, &ben, &cat, &dan] {
            assert_eq!(device.keys.epoch(CORE).unwrap(), 3);
            assert_eq!(device.core_keys(3), keys, "{}", device.name);
            assert!(matches!(
                device.keys.core_key(CORE, 4),
                Err(Error::NoKey(4))
            ));
            let members = device.keys.members(CORE).unwrap();
            assert_eq!(names(&members), ["emily", "ben", "cat", "dan"]);
            assert_eq!(members[3], dan.keys.member());
        }
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[i + 1..].contains(key), "epoch {i}");
        }
    });
}

#[test]
fn a_new_member_gets_the_keys_from_before_it_joined() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        // A removal is part of the history too.
        remove(&mut server, &emily, &ben);
        emily.sync(&server);
        cat.sync(&server);
        let before = emily.core_keys(3);

        let dan = Device::new(suite, "dan");
        let commit = add(&mut server, &cat, &dan, &[&emily]);
        assert_eq!(dan.core_keys(3), before);
        assert_eq!(dan.core_keys(4), emily.core_keys(4));
        // 32 bytes for each earlier epoch, and 28 to seal them.
        assert_eq!(commit.history.len(), 4 * 32 + 28);
    });
}

#[test]
fn a_removed_member_gets_nothing_new() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        let had = cat.core_keys(2);
        let commit = remove(&mut server, &emily, &cat);
        assert!(commit.welcome.is_none());
        emily.sync(&server);
        ben.sync(&server);

        // Cat's device sees that it was removed, and by whom.
        let changes = cat.sync(&server);
        assert_eq!(changes[0].by, emily.keys.member());
        assert_eq!(changes[0].removed, [cat.keys.member()]);
        assert!(matches!(cat.keys.epoch(CORE), Err(Error::Removed)));
        assert!(matches!(cat.keys.members(CORE), Err(Error::Removed)));

        // Dan comes in, and Cat is given everything the server ever had.
        let dan = Device::new(suite, "dan");
        let later = add(&mut server, &ben, &dan, &[&emily]);
        for commit in &server.commits {
            let processed = cat.keys.process(CORE, commit, &all);
            assert!(matches!(processed, Err(Error::Removed)));
        }
        assert!(matches!(cat.join(&later), Err(Error::Invalid(_))));

        // She has the keys she had, and none after.
        assert_eq!(cat.core_keys(2), had);
        for epoch in [3, 4] {
            let hers = cat.keys.core_key(CORE, epoch);
            assert!(matches!(hers, Err(Error::NoKey(_))), "epoch {epoch}");
            let theirs = emily.keys.core_key(CORE, epoch).unwrap();
            assert!(!had.contains(theirs.expose()), "epoch {epoch}");
        }
        assert_eq!(
            names(&ben.keys.members(CORE).unwrap()),
            ["emily", "ben", "dan"]
        );
        assert_eq!(emily.core_keys(4), dan.core_keys(4));
    });
}

#[test]
fn a_removed_member_can_come_back() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        remove(&mut server, &emily, &cat);
        for device in [&emily, &ben, &cat] {
            device.sync(&server);
        }
        add(&mut server, &ben, &cat, &[&emily]);
        assert_eq!(cat.core_keys(4), emily.core_keys(4));
        assert_eq!(cat.keys.epoch(CORE).unwrap(), 4);
    });
}

#[test]
fn the_state_survives_a_restart_at_every_step() {
    in_both_suites(|suite| {
        let [mut emily, mut ben, mut cat] = ["emily", "ben", "cat"].map(|n| Device::new(suite, n));
        let mut server = Server::default();
        emily.keys.create(CORE).unwrap();
        emily.restart();

        // Ben's process ends between publishing the key package and joining,
        // Emily's between making the commit and hearing about it.
        let package = ben.package();
        ben.restart();
        let commit = emily.keys.add_member(CORE, 0, &ben.keys.member(), &package);
        let commit = commit.unwrap();
        emily.restart();
        assert_eq!(emily.keys.pending(CORE).unwrap(), Some(commit.clone()));
        assert_eq!(emily.keys.epoch(CORE).unwrap(), 0);
        assert!(server.accepts(&commit));
        assert_eq!(emily.sync(&server)[0].by, emily.keys.member());
        assert_eq!(emily.keys.pending(CORE).unwrap(), None);
        ben.join(&commit).unwrap();

        for device in [&mut emily, &mut ben] {
            device.restart();
        }
        assert_eq!(emily.core_keys(1), ben.core_keys(1));
        add(&mut server, &ben, &cat, &[&emily]);
        for device in [&mut emily, &mut ben, &mut cat] {
            device.restart();
        }
        remove(&mut server, &cat, &emily);
        for device in [&mut emily, &mut ben, &mut cat] {
            device.sync(&server);
            device.restart();
        }
        assert!(matches!(emily.keys.epoch(CORE), Err(Error::Removed)));
        assert_eq!(emily.core_keys(2), ben.core_keys(2));
        assert_eq!(ben.core_keys(3), cat.core_keys(3));
    });
}

#[test]
fn of_two_changes_at_once_the_server_takes_one() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        let dan = Device::new(suite, "dan");
        let package = dan.package();

        let removal = emily
            .keys
            .remove_member(CORE, 2, &cat.keys.member())
            .unwrap();
        let addition = ben.keys.add_member(CORE, 2, &dan.keys.member(), &package);
        let addition = addition.unwrap();
        assert!(server.accepts(&removal));
        assert!(!server.accepts(&addition));

        // Ben's commit is dropped when Emily's arrives, and he makes it again.
        // The key package was never used, so it still serves.
        assert_eq!(ben.sync(&server)[0].by, emily.keys.member());
        emily.sync(&server);
        assert_eq!(ben.keys.pending(CORE).unwrap(), None);
        let addition = ben.keys.add_member(CORE, 3, &dan.keys.member(), &package);
        let addition = addition.unwrap();
        assert!(server.accepts(&addition));
        emily.sync(&server);
        ben.sync(&server);
        dan.join(&addition).unwrap();
        assert_eq!(emily.core_keys(4), dan.core_keys(4));
        assert_eq!(
            names(&dan.keys.members(CORE).unwrap()),
            ["emily", "ben", "dan"]
        );
    });
}

#[test]
fn one_change_waits_for_the_server_at_a_time() {
    let (mut server, emily, ben, cat) = three(Suite::X25519);
    let first = emily
        .keys
        .remove_member(CORE, 2, &cat.keys.member())
        .unwrap();
    let again = emily.keys.remove_member(CORE, 2, &ben.keys.member());
    assert!(matches!(again, Err(Error::Pending)));

    // The server says it will not take it.
    emily.keys.discard(CORE, &first).unwrap();
    assert_eq!(emily.keys.pending(CORE).unwrap(), None);
    let second = remove(&mut server, &emily, &ben);
    // Another process of hers is late to say the same of the first.
    emily.keys.discard(CORE, &first).unwrap();
    assert_eq!(emily.keys.pending(CORE).unwrap(), Some(second));
    emily.sync(&server);
    cat.sync(&server);
    assert_eq!(emily.core_keys(3), cat.core_keys(3));
}

#[test]
fn the_caller_decides_before_anything_changes() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        let dan = Device::new(suite, "dan");
        let package = dan.package();

        // A key package from the server that is not Dan's, by key or by name.
        let mut other = dan.keys.member();
        other.name = "dana".into();
        for member in [&other, &cat.keys.member()] {
            let added = emily.keys.add_member(CORE, 2, member, &package);
            assert!(matches!(added, Err(Error::Refused)));
        }

        let commit = emily.keys.add_member(CORE, 2, &dan.keys.member(), &package);
        let commit = commit.unwrap();
        assert!(server.accepts(&commit));
        emily.sync(&server);

        // Ben is shown who does what, and says no.
        let shown = std::cell::RefCell::new(None);
        let no = |change: &Change| {
            *shown.borrow_mut() = Some(change.clone());
            false
        };
        let refused = ben.keys.process(CORE, &commit, &no);
        assert!(matches!(refused, Err(Error::Refused)));
        let addition = Change {
            epoch: 3,
            by: emily.keys.member(),
            added: vec![dan.keys.member()],
            removed: vec![],
        };
        assert_eq!(shown.take(), Some(addition));
        assert_eq!(ben.keys.epoch(CORE).unwrap(), 2);

        // Dan is shown everyone he would share the core with.
        let refused = dan.keys.join(CORE, &commit, &no);
        assert!(matches!(refused, Err(Error::Refused)));
        let change = shown.take().unwrap();
        assert_eq!(change.by, emily.keys.member());
        assert_eq!(names(&change.added), ["emily", "ben", "cat", "dan"]);
        assert!(matches!(dan.keys.epoch(CORE), Err(Error::NotAMember)));

        // Nothing was used up by saying no.
        ben.sync(&server);
        dan.join(&commit).unwrap();
        assert_eq!(ben.core_keys(3), dan.core_keys(3));
    });
}

#[test]
fn a_commit_is_applied_once_and_in_order() {
    let (mut server, emily, ben, cat) = three(Suite::X25519);
    let dan = Device::new(Suite::X25519, "dan");
    add(&mut server, &emily, &dan, &[]);
    remove(&mut server, &emily, &cat);
    emily.sync(&server);

    let process = |commit: &Commit| ben.keys.process(CORE, commit, &all);
    let early = process(&server.commits[3]);
    assert!(matches!(
        early,
        Err(Error::OutOfOrder { at: 2, follows: 3 })
    ));
    process(&server.commits[2]).unwrap();
    let twice = process(&server.commits[2]);
    assert!(matches!(
        twice,
        Err(Error::OutOfOrder { at: 3, follows: 2 })
    ));
    process(&server.commits[3]).unwrap();
    assert_eq!(ben.core_keys(4), emily.core_keys(4));
}

#[test]
fn what_the_server_changes_is_refused() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, _cat) = three(suite);
        let dan = Device::new(suite, "dan");
        let package = dan.package();
        let commit = emily.keys.add_member(CORE, 2, &dan.keys.member(), &package);
        let commit = commit.unwrap();
        assert!(server.accepts(&commit));
        let welcome = commit.welcome.as_ref().unwrap();

        // Every bit counts; a sample of them is enough to see it.
        let changed = |bytes: &[u8]| -> Vec<Vec<u8>> {
            let step = (bytes.len() / 40).max(1);
            let flipped = (0..bytes.len()).step_by(step).map(|i| {
                let mut copy = bytes.to_vec();
                copy[i] ^= 1;
                copy
            });
            flipped.chain([vec![], bytes[1..].to_vec()]).collect()
        };
        let process = |commit: &Commit| ben.keys.process(CORE, commit, &all);
        for bad in changed(&commit.commit) {
            let commit = Commit {
                commit: bad,
                ..commit.clone()
            };
            assert!(process(&commit).is_err());
        }
        for bad in changed(welcome) {
            let commit = Commit {
                welcome: Some(bad),
                ..commit.clone()
            };
            assert!(dan.join(&commit).is_err());
        }
        for bad in changed(&commit.history) {
            let commit = Commit {
                history: bad,
                ..commit.clone()
            };
            assert!(matches!(process(&commit), Err(Error::History)));
            assert!(matches!(dan.join(&commit), Err(Error::History)));
        }
        for bad in changed(&package) {
            emily.sync(&server);
            let added = emily.keys.add_member(CORE, 3, &dan.keys.member(), &bad);
            assert!(added.is_err());
        }
        let commit_of_4 = Commit {
            epoch: 4,
            ..commit.clone()
        };
        assert!(matches!(dan.join(&commit_of_4), Err(Error::Invalid(_))));
        // An older history is for another epoch.
        let old = Commit {
            history: server.commits[1].history.clone(),
            ..commit.clone()
        };
        assert!(matches!(process(&old), Err(Error::History)));
        // It does not do what the server says, and nobody is asked about it.
        for op in [Op::Remove(dan.keys.member()), Op::Add(ben.keys.member())] {
            let other = Commit {
                op,
                ..commit.clone()
            };
            let never = |_: &Change| panic!("it was refused before");
            for refused in [
                ben.keys.process(CORE, &other, &never),
                dan.keys.join(CORE, &other, &never),
            ] {
                assert!(
                    matches!(refused, Err(Error::Invalid(why)) if why.contains("what it says"))
                );
            }
        }

        // After all that both still take the real ones.
        ben.sync(&server);
        dan.join(&commit).unwrap();
        assert_eq!(ben.core_keys(3), dan.core_keys(3));
    });
}

/// Dan and Emily share a second core with Megan. If the server could pass its
/// welcome off as the first core's, Dan would write notes for the first core
/// that Megan can read.
#[test]
fn a_welcome_is_for_the_core_it_names() {
    let (_server, emily, _ben, _cat) = three(Suite::X25519);
    let dan = Device::new(Suite::X25519, "dan");
    let adds = |package: &[u8]| {
        emily.keys.forget("acme/other").unwrap();
        emily.keys.create("acme/other").unwrap();
        let added = emily
            .keys
            .add_member("acme/other", 0, &dan.keys.member(), package);
        added.unwrap()
    };
    // It gave Emily the key package Dan left for the first core.
    let refused = dan.join(&adds(&dan.package()));
    assert!(matches!(refused, Err(Error::Invalid(why)) if why.contains("another core")));
    let commit = adds(&dan.package_for("acme/other"));
    let refused = dan.join(&commit);
    assert!(matches!(refused, Err(Error::Invalid(why)) if why.contains("no key package")));
    dan.keys.join("acme/other", &commit, &all).unwrap();
    assert!(matches!(dan.keys.epoch(CORE), Err(Error::NotAMember)));

    // The name goes into the key as well.
    let other = dan.keys.core_key("acme/other", 0).unwrap();
    assert_ne!(other.expose(), &emily.core_keys(0)[0]);
}

#[test]
fn a_key_package_serves_once() {
    let (mut server, emily, ben, _cat) = three(Suite::X25519);
    let dan = Device::new(Suite::X25519, "dan");
    let package = dan.package();
    let commit = emily.keys.add_member(CORE, 2, &dan.keys.member(), &package);
    let commit = commit.unwrap();
    assert!(server.accepts(&commit));
    emily.sync(&server);
    ben.sync(&server);
    dan.join(&commit).unwrap();
    assert!(matches!(dan.join(&commit), Err(Error::AlreadyAMember(3))));
    // The secret half is gone from Dan's device.
    dan.keys.forget(CORE).unwrap();
    assert!(matches!(dan.join(&commit), Err(Error::Invalid(_))));
    // And to the others he is in already.
    let again = dan.package();
    let added = emily.keys.add_member(CORE, 3, &dan.keys.member(), &again);
    assert!(matches!(added, Err(Error::Invalid(_))));
    // Those for two cores do not get in each other's way.
    let megan = Device::new(Suite::X25519, "megan");
    let packages = [CORE, "acme/other"].map(|core| megan.package_for(core));
    emily.keys.create("acme/other").unwrap();
    for (core, package) in [CORE, "acme/other"].into_iter().zip(&packages) {
        let at = emily.keys.epoch(core).unwrap();
        let commit = emily
            .keys
            .add_member(core, at, &megan.keys.member(), package);
        megan.keys.join(core, &commit.unwrap(), &all).unwrap();
    }
}

/// Ben's directory is lost, or put back from a backup. He is removed, added
/// again, and has everything.
#[test]
fn a_device_that_cannot_follow_is_added_again() {
    in_both_suites(|suite| {
        let (mut server, emily, ben, cat) = three(suite);
        remove(&mut server, &emily, &ben);
        emily.sync(&server);
        // Ben never saw the removal: his device is still at epoch 2.
        let commit = add(&mut server, &emily, &ben, &[&cat]);
        assert_eq!(ben.keys.epoch(CORE).unwrap(), 4);
        assert_eq!(ben.core_keys(4), cat.core_keys(4));
        assert!(matches!(ben.join(&commit), Err(Error::AlreadyAMember(4))));

        // The new member carries on like any other.
        remove(&mut server, &ben, &cat);
        emily.sync(&server);
        ben.sync(&server);
        assert_eq!(ben.core_keys(5), emily.core_keys(5));
    });
}

/// A core deleted and made again under its old name has other keys. A device
/// does not go from one to the other without being told to, and keeps the first
/// ones to read with until it is told to forget them.
#[test]
fn a_core_made_again_is_another_core() {
    let (_server, emily, ben, _cat) = three(Suite::X25519);
    assert!(matches!(
        emily.keys.create(CORE),
        Err(Error::AlreadyAMember(2))
    ));
    let first = emily.core_keys(2);
    let old = |device: &Device, epoch| {
        let keys = device.keys.old_keys(CORE, epoch).unwrap();
        keys.iter().map(|key| *key.expose()).collect::<Vec<_>>()
    };
    assert_eq!(old(&emily, 0), [[0; 32]; 0]);
    emily.keys.set_aside(CORE).unwrap();
    let nothing = emily.keys.set_aside(CORE);
    assert!(matches!(nothing, Err(Error::NotAMember)));
    assert!(matches!(emily.keys.epoch(CORE), Err(Error::NotAMember)));
    assert!(matches!(
        emily.keys.core_key(CORE, 0),
        Err(Error::NotAMember)
    ));
    emily.keys.create(CORE).unwrap();
    let mut server = Server::default();
    for name in ["dan", "megan", "fay"] {
        add(&mut server, &emily, &Device::new(Suite::X25519, name), &[]);
    }
    let package = ben.package();
    let commit = emily.keys.add_member(CORE, 3, &ben.keys.member(), &package);
    let commit = commit.unwrap();
    assert!(matches!(ben.join(&commit), Err(Error::History)));
    ben.keys.set_aside(CORE).unwrap();
    ben.join(&commit).unwrap();
    assert_eq!(ben.keys.epoch(CORE).unwrap(), 4);

    // It may happen more than once.
    emily.keys.set_aside(CORE).unwrap();
    for (epoch, key) in first.iter().enumerate() {
        assert_eq!(old(&ben, epoch as u64), [*key]);
        assert_eq!(old(&emily, epoch as u64).len(), 2);
        assert!(old(&emily, epoch as u64).contains(key));
    }
    assert_eq!((old(&emily, 3).len(), old(&emily, 4).len()), (1, 0));
    ben.keys.forget(CORE).unwrap();
    assert_eq!(old(&ben, 0), [[0; 32]; 0]);
    assert!(matches!(ben.keys.epoch(CORE), Err(Error::NotAMember)));
}

#[test]
fn a_member_cannot_remove_itself_or_a_stranger() {
    let (_server, emily, _ben, _cat) = three(Suite::X25519);
    let dan = Device::new(Suite::X25519, "dan");
    let mut renamed = emily.keys.member();
    renamed.name = "ben".into();
    for member in [emily.keys.member(), dan.keys.member(), renamed] {
        let removed = emily.keys.remove_member(CORE, 2, &member);
        assert!(matches!(removed, Err(Error::Invalid(_))));
    }
    assert_eq!(emily.keys.pending(CORE).unwrap(), None);
}

#[test]
fn a_core_has_one_cipher_suite() {
    let (_server, emily, _ben, _cat) = three(Suite::X25519);
    let dan = Device::new(Suite::P256, "dan");
    let package = dan.package();
    let added = emily.keys.add_member(CORE, 2, &dan.keys.member(), &package);
    assert!(matches!(added, Err(Error::Invalid(_))));
}

/// Ben's hook decided on something, and his daemon has moved on since.
#[test]
fn a_change_is_made_in_the_epoch_it_was_decided_in() {
    let (mut server, emily, ben, cat) = three(Suite::X25519);
    let dan = Device::new(Suite::X25519, "dan");
    let package = dan.package();
    remove(&mut server, &emily, &cat);
    ben.sync(&server);
    for commit in [
        ben.keys.add_member(CORE, 2, &dan.keys.member(), &package),
        ben.keys.remove_member(CORE, 2, &emily.keys.member()),
    ] {
        assert!(matches!(
            commit,
            Err(Error::OutOfOrder { at: 3, follows: 2 })
        ));
    }
    assert_eq!(ben.keys.pending(CORE).unwrap(), None);
    let commit = ben.keys.add_member(CORE, 3, &dan.keys.member(), &package);
    assert!(server.accepts(&commit.unwrap()));
}

/// A hook, a daemon and a person at a terminal, on one machine.
#[test]
fn processes_share_a_directory() {
    let (mut server, emily, ben, cat) = three(Suite::X25519);
    remove(&mut server, &emily, &cat);
    emily.sync(&server);
    let commit = &server.commits[2];
    let wins: usize = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let ben = &ben;
                scope.spawn(move || {
                    let keys = open(&ben.dir, ben.name, ben.suite, &ben.secret);
                    match keys.process(CORE, commit, &all) {
                        Ok(_) => 1,
                        Err(Error::OutOfOrder { at: 3, follows: 2 }) => 0,
                        Err(error) => panic!("{error}"),
                    }
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    });
    assert_eq!(wins, 1);
    assert_eq!(ben.core_keys(3), emily.core_keys(3));
}
