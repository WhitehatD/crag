//! [`GroupKeys`] over OpenMLS, with its state in a directory.

use crate::disk::{Dir, Lock};
use crate::history::{self, KEY};
use crate::provider::{Provider, Signing};
use crate::storage::{pack, unpack, Store, StoreError};
use crate::{without_team, Change, Commit, Error, GroupKeys, KeyPackages, Member, Op, Wanted};
use crag_crypto::encoding::hex;
use crag_crypto::{ct_eq, sha256, Domain, KeyStore, PublicKey, Secret};
use openmls::prelude::tls_codec::Deserialize as _;
use openmls::prelude::{
    BasicCredential, Capabilities, Credential, CredentialWithKey, GroupId, KeyPackage,
    KeyPackageBundle, KeyPackageRef, LeafNode, LeafNodeIndex, Lifetime, MlsGroup,
    MlsGroupJoinConfig, MlsMessageBodyIn, MlsMessageIn, MlsMessageOut, OpenMlsProvider,
    ProcessedMessageContent, Proposal, ProtocolMessage, ProtocolVersion, Sender, StagedCommit,
    StagedWelcome,
};
use openmls_traits::storage::StorageProvider as _;
use openmls_traits::types::Ciphersuite;
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// The exporter's label. The context is what the caller calls the core: its id.
const LABEL: &str = "crag core key";

/// Names the file of a core.
const CORE_FILE: Domain = Domain::new("crag-mls/core-file/v1");

/// Names the files of a member's key packages for a core.
const PACKAGES_FILE: Domain = Domain::new("crag-mls/packages-file/v1");

/// The first byte of every file, to tell a later format by.
const FORMAT: u8 = 1;

/// How long a key package can be used, and the longest a member accepts, which
/// RFC 9420 (section 7.2) leaves to the application to say.
///
/// OpenMLS checks it when a member processes the addition, not only when it is
/// made. A device that was off until after that cannot follow and has to be
/// added again, so the time is long.
///
/// The secret half is kept for as long, that of a last resort too. RFC 9750
/// (section 5.1) would delete that one when a new one takes its place. But a
/// welcome made with it may be waiting.
const LIFETIME: Duration = Duration::from_secs(365 * 24 * 3600);

/// How old a set of key packages gets before a new one takes its place.
const CURRENT: Duration = Duration::from_secs(90 * 24 * 3600);

/// How old a set is at the least when a new one takes its place because the
/// server says that it is used up. Until then there is its last resort.
const USED_UP: Duration = Duration::from_secs(3600);

/// The most sets kept for a core. In a year at rest it comes to five.
const SETS: usize = 8;

/// One-time key packages in a set: one for the addition, and one for a member
/// who asks at the same time and comes second. A set is for one core.
const ONE_TIME: usize = 2;

/// How far a clock may be behind the one that made a key package, which is good from this
/// long before it was made. Every member checks that by its own clock when somebody is
/// added, and one that finds a package is not good yet cannot follow. A computer whose
/// battery is empty, or that runs two systems, is hours off, and two days are enough for
/// one that has the wrong date by a day. It costs nothing: what is good for a year is not
/// kept for less because it began earlier.
const CLOCK_SKEW: Duration = Duration::from_secs(48 * 3600);

/// The random bytes a group's identifier starts with. The core's name follows.
const ID_RANDOM: usize = 16;

/// One member's team keys, over OpenMLS.
///
/// Its directory belongs to one member on one machine. It must not be copied
/// to a second machine or put back from a backup: two devices in one place, or
/// one that went back in time, cannot follow the group. A device that lost its
/// directory is removed and added again, and has the whole history back.
pub struct OpenMls {
    dir: Dir,
    name: String,
    key: Box<dyn KeyStore + Send + Sync>,
    suite: Ciphersuite,
}

impl OpenMls {
    /// Opens a member's directory, or makes it, readable by the current user
    /// only. One that belongs to another user or that others can open is
    /// refused. Nobody else may be able to rename things where it is, or they
    /// could put a directory of theirs in its place.
    ///
    /// `name` and `key` are how the cores know this member. The key is the one
    /// the device signs its entries with. It is not stored here, and must be
    /// the same each time.
    ///
    /// What kind of key it is decides the cipher suite. A core has one suite,
    /// and only members with that kind of key:
    ///
    /// - Ed25519: `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`, 0x0001, the
    ///   default, and the one every MLS implementation has.
    /// - P-256: `MLS_128_DHKEMP256_AES128GCM_SHA256_P256`, 0x0002, for
    ///   organisations that may use only algorithms NIST has approved.
    ///
    /// Any other is refused.
    pub fn open(
        dir: &Path,
        name: &str,
        key: impl KeyStore + Send + Sync + 'static,
    ) -> Result<OpenMls, Error> {
        let suite = match key.public_key() {
            PublicKey::Ed25519(_) => Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519,
            PublicKey::P256(_) => Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256,
            PublicKey::P384(_) => return Err(invalid("a P-384 key is in no cipher suite here")),
        };
        Ok(OpenMls {
            dir: Dir::open(dir)?,
            name: name.to_owned(),
            key: Box::new(key),
            suite,
        })
    }

    fn signing(&self) -> Signing<'_> {
        Signing {
            key: &*self.key,
            suite: self.suite,
        }
    }

    fn credential(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: BasicCredential::new(self.name.as_bytes().to_vec()).into(),
            signature_key: self.key.public_key().as_bytes().to_vec().into(),
        }
    }

    /// Makes a set of key packages for a core and saves it.
    fn new_set(&self, lock: &Lock, core: &str, lifetime: Duration) -> Result<Set, Error> {
        let set = Set {
            one_time: (0..ONE_TIME)
                .map(|_| self.new_key_package(lifetime))
                .collect::<Result<_, Error>>()?,
            // A key package like any other. The server is told which it is.
            last_resort: self.new_key_package(lifetime)?,
        };
        let file = self.set_file(core, set.last_resort.reference.as_slice());
        self.write(lock, &file, &set)?;
        Ok(set)
    }

    /// How the files begin that have this member's key packages for a core. One
    /// that comes back with a new key leaves new ones.
    fn sets(&self, core: &str) -> String {
        let key = self.key.public_key();
        let core = without_team(core).as_bytes();
        let whose = [core, self.name.as_bytes(), key.as_bytes()];
        format!("{SET}{}-", hex(&sha256(PACKAGES_FILE.over(&whose))))
    }

    fn set_file(&self, core: &str, set: &[u8]) -> String {
        self.sets(core) + &hex(set)
    }

    fn new_key_package(&self, lifetime: Duration) -> Result<Package, Error> {
        let provider = Provider::default();
        let package = KeyPackage::builder()
            .key_package_lifetime(good_for(lifetime))
            .leaf_node_capabilities(Capabilities::for_provider(provider.crypto()))
            .build(self.suite, &provider, &self.signing(), self.credential())
            .map_err(invalid)?
            .into_key_package();
        let reference = package.hash_ref(provider.crypto()).map_err(invalid)?;
        Ok(Package {
            reference,
            store: provider.store,
        })
    }

    fn write(&self, lock: &Lock, file: &str, value: &impl Serialize) -> Result<(), Error> {
        Ok(self.dir.write(lock, file, &to_file(value)?)?)
    }

    fn read<T: for<'a> Deserialize<'a>>(&self, file: &str) -> Result<Option<T>, Error> {
        let Some(bytes) = self.dir.read(file)? else {
            return Ok(None);
        };
        match bytes.split_first() {
            Some((&FORMAT, packed)) => Ok(Some(unpack(packed)?)),
            _ => Err(StoreError("written by another version of crag".into()).into()),
        }
    }

    fn saved(&self, core: &str) -> Result<Saved, Error> {
        self.read(&core_file(core))?.ok_or(Error::NotAMember)
    }

    fn state(&self, core: &str) -> Result<State, Error> {
        let saved = self.saved(core)?;
        let place = saved.place.ok_or(Error::Removed)?;
        let provider = Provider { store: place.store };
        let group = MlsGroup::load(&provider.store, &GroupId::from_slice(&place.group))?;
        let group = group.ok_or_else(|| StoreError("the group is missing".into()))?;
        // Others refuse what this key signs in the name of another's leaf,
        // and by then the server has given the epoch away.
        self.check_leaf(group.own_leaf_node())?;
        Ok(State {
            keys: saved.keys,
            group,
            provider,
            pending: place.pending,
            wanted: saved.wanted,
        })
    }

    /// Refuses a directory opened with another name or key than before.
    fn check_leaf(&self, own: Option<&LeafNode>) -> Result<(), Error> {
        match own.map(leaf_member).transpose()? {
            Some(member) if member == self.member() => Ok(()),
            _ => Err(StoreError("they are of a member with another name or key".into()).into()),
        }
    }

    fn save(&self, lock: &Lock, core: &str, state: State) -> Result<(), Error> {
        let place = Place {
            group: state.group.group_id().as_slice().to_vec(),
            store: state.provider.store,
            pending: state.pending,
        };
        let saved = Saved {
            keys: state.keys,
            place: Some(place),
            wanted: state.wanted,
        };
        self.write(lock, &core_file(core), &saved)
    }

    /// Makes a commit and saves it as pending, and next to it what it is for. One that
    /// adds and removes nobody gives the members the next key.
    fn commit(
        &self,
        lock: &Lock,
        core: &str,
        mut state: State,
        wanted: Wanted,
        add: Option<KeyPackage>,
        remove: Option<LeafNodeIndex>,
    ) -> Result<Commit, Error> {
        let op = wanted.op.clone();
        let (group, provider) = (&mut state.group, &state.provider);
        let renews = add.is_none() && remove.is_none();
        // A removal always gives the members left a fresh secret (RFC 9420,
        // section 12.4), and so does a commit that changes nobody. An addition does
        // not need one, and without it the commit does not grow with the group.
        let made = on_one_thread(|| {
            group
                .commit_builder()
                .force_self_update(renews)
                .propose_adds(add)
                .propose_removals(remove)
                .load_psks(provider.storage())
                .map_err(invalid)?
                .create_group_info(false)
                .build(provider.rand(), provider.crypto(), &self.signing(), |_| {
                    true
                })
                .map_err(invalid)?
                .stage_commit(provider)
                .map_err(invalid)
        })??;

        let staged = state.group.pending_commit().expect("it was just made");
        let epoch = staged.epoch().as_u64();
        let key =
            core_key(staged.export_secret(state.provider.crypto(), LABEL, core.as_bytes(), KEY))?;
        let commit = Commit {
            epoch,
            fingerprint: history::fingerprint(core, epoch, &key),
            welcome: made.to_welcome_msg().map(to_bytes).transpose()?,
            commit: to_bytes(made.into_commit())?,
            history: history::seal(core, epoch, &key, &op, &state.keys.0)?,
            op,
        };
        state.pending = Some(commit.clone());
        state.wanted.retain(|other| other.op != wanted.op);
        state.wanted.push(wanted);
        self.save(lock, core, state)?;
        Ok(commit)
    }

    /// The state, if the device is still at epoch `at` and can make a commit
    /// there.
    fn free(&self, core: &str, at: u64) -> Result<State, Error> {
        let state = self.state(core)?;
        if state.pending.is_some() {
            return Err(Error::Pending);
        }
        match state.group.epoch().as_u64() {
            now if now == at => Ok(state),
            now => Err(Error::OutOfOrder {
                at: now,
                follows: at,
            }),
        }
    }

    /// Opens the welcome that comes with a commit, with the key package it is for. That is
    /// not used up by it.
    fn open_welcome(&self, core: &str, commit: &Commit) -> Result<Opened, Error> {
        let welcome = commit.welcome.as_deref().unwrap_or_default();
        let MlsMessageBodyIn::Welcome(welcome) = message(welcome)? else {
            return Err(invalid("not a welcome"));
        };
        let asked = |package: &Package| {
            let mut secrets = welcome.secrets().iter();
            secrets.any(|secret| secret.new_member() == package.reference)
        };
        let mut package = None;
        for (file, _) in self.dir.list(&self.sets(core))? {
            let Some(mut set) = self.read::<Set>(&file)? else {
                continue;
            };
            if let Some(i) = set.one_time.iter().position(asked) {
                let store = set.one_time.remove(i).store;
                package = Some((store, Some((file, set))));
            } else if asked(&set.last_resort) {
                package = Some((set.last_resort.store, None));
            }
        }
        let Some((store, used)) = package else {
            return Err(invalid("the welcome is for no key package of this device"));
        };
        let provider = Provider { store };
        let config = MlsGroupJoinConfig::builder()
            .use_ratchet_tree_extension(true)
            .build();
        // The other members' key packages were checked when they were added.
        // One that has run out since is no reason to stay outside (RFC 9420,
        // section 7.3, leaves the check to us).
        let staged = on_one_thread(|| {
            StagedWelcome::build_from_welcome(&provider, &config, welcome)
                .map_err(invalid)?
                .skip_lifetime_validation()
                .build()
                .map_err(invalid)
        })??;
        self.check_leaf(staged.own_leaf_node())?;

        // Without this a server could pass one core's welcome off as
        // another's, and have the notes for one read by the members of both.
        let context = staged.group_context();
        if context.group_id().as_slice().get(ID_RANDOM..) != Some(core.as_bytes()) {
            return Err(invalid("the welcome is to another core"));
        }
        if context.epoch().as_u64() != commit.epoch {
            return Err(invalid("the welcome is to another epoch than it says"));
        }
        // `approve` may go by what the server says was done.
        if commit.op != Op::Add(self.member()) {
            return Err(invalid("a commit that does not do what it says"));
        }
        Ok(Opened {
            staged,
            provider,
            used,
        })
    }
}

impl GroupKeys for OpenMls {
    fn member(&self) -> Member {
        Member {
            name: self.name.clone(),
            key: self.key.public_key(),
        }
    }

    fn key_packages(
        &self,
        core: &str,
        set: &[u8],
        one_time_left: u64,
    ) -> Result<Option<KeyPackages>, Error> {
        let theirs = self.set_file(core, set);
        let younger = |age: Option<Duration>, than| age.is_some_and(|age| age < than);
        // As nearly always, and it takes no lock.
        if one_time_left > 0 && younger(self.dir.age(&theirs)?, CURRENT) {
            return Ok(None);
        }

        let lock = self.dir.lock()?;
        let (all, prefix) = (self.dir.list(SET)?, self.sets(core));
        let ours = all.iter().filter(|(file, _)| file.starts_with(&prefix));
        let mut ours = Vec::from_iter(ours);
        if let Some((newest, age)) = ours.first() {
            if *newest != theirs && younger(*age, CURRENT) {
                // It did not arrive, or the server has lost it.
                let set = self.read::<Set>(newest)?;
                return set.map(|set| set.public()).transpose();
            }
            if younger(*age, USED_UP) {
                return Ok(None);
            }
        }
        // What has run out goes for every core, and what is too much for this.
        ours.drain(..ours.len().min(SETS - 1));
        for file in &all {
            if ours.contains(&file) || file.1.is_some_and(|age| age > LIFETIME) {
                self.dir.remove(&lock, &file.0)?;
            }
        }
        Ok(Some(self.new_set(&lock, core, LIFETIME)?.public()?))
    }

    fn create(&self, core: &str) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        match self.epoch(core) {
            Err(Error::NotAMember) => {}
            Err(error) => return Err(error),
            Ok(epoch) => return Err(Error::AlreadyAMember(epoch)),
        }
        // Two cores with one name, one after the other, are two groups.
        let random = crag_crypto::random::<ID_RANDOM>()?;
        let id = [random.expose(), core.as_bytes()].concat();
        let provider = Provider::default();
        let group = MlsGroup::builder()
            .with_group_id(GroupId::from_slice(&id))
            .ciphersuite(self.suite)
            .use_ratchet_tree_extension(true)
            .with_capabilities(Capabilities::for_provider(provider.crypto()))
            .lifetime(good_for(LIFETIME))
            .build(&provider, &self.signing(), self.credential())
            .map_err(invalid)?;
        let key = core_key(group.export_secret(provider.crypto(), LABEL, core.as_bytes(), KEY))?;
        let state = State {
            keys: Keys::default().and(&key),
            group,
            provider,
            pending: None,
            wanted: Vec::new(),
        };
        self.save(&lock, core, state)
    }

    fn add_member(
        &self,
        core: &str,
        at: u64,
        member: &Member,
        key_package: &[u8],
    ) -> Result<Commit, Error> {
        let lock = self.dir.lock()?;
        let state = self.free(core, at)?;
        let MlsMessageBodyIn::KeyPackage(package) = message(key_package)? else {
            return Err(invalid("not a key package"));
        };
        let package = package
            .validate(state.provider.crypto(), ProtocolVersion::Mls10)
            .map_err(checked)?;
        if added_member(&package)? != *member {
            return Err(Error::Refused);
        }
        let wanted = Wanted {
            op: Op::Add(member.clone()),
            asked: at,
            key_package: Some(key_package.to_vec()),
        };
        self.commit(&lock, core, state, wanted, Some(package), None)
    }

    fn remove_member(&self, core: &str, at: u64, member: &Member) -> Result<Commit, Error> {
        let lock = self.dir.lock()?;
        let state = self.free(core, at)?;
        let leaf = state
            .group
            .members()
            .find(|m| m.signature_key == member.key.as_bytes())
            .filter(|m| m.credential.serialized_content() == member.name.as_bytes())
            .ok_or_else(|| invalid("no such member"))?;
        let wanted = Wanted {
            op: Op::Remove(member.clone()),
            asked: at,
            key_package: None,
        };
        self.commit(&lock, core, state, wanted, None, Some(leaf.index))
    }

    fn renew(&self, core: &str, at: u64) -> Result<Commit, Error> {
        let lock = self.dir.lock()?;
        let state = self.free(core, at)?;
        let wanted = Wanted {
            op: Op::Renew(self.member()),
            asked: at,
            key_package: None,
        };
        self.commit(&lock, core, state, wanted, None, None)
    }

    fn pending(&self, core: &str) -> Result<Option<Commit>, Error> {
        Ok(self.saved(core)?.place.ok_or(Error::Removed)?.pending)
    }

    fn discard(&self, core: &str, commit: &Commit) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        let mut state = self.state(core)?;
        if state.pending.as_ref() != Some(commit) {
            return Ok(());
        }
        state.group.clear_pending_commit(&state.provider.store)?;
        state.pending = None;
        self.save(&lock, core, state)
    }

    fn wanted(&self, core: &str) -> Result<Vec<Wanted>, Error> {
        Ok(self.saved(core)?.wanted)
    }

    fn give_up(&self, core: &str, op: &Op) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        let mut saved = self.saved(core)?;
        let pending = saved.place.as_ref().and_then(|p| p.pending.as_ref());
        let again = pending.is_some_and(|commit| commit.op == *op);
        if again || saved.wanted.iter().all(|wanted| wanted.op != *op) {
            return Ok(());
        }
        saved.wanted.retain(|wanted| wanted.op != *op);
        self.write(&lock, &core_file(core), &saved)
    }

    fn join(
        &self,
        core: &str,
        commit: &Commit,
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error> {
        let lock = self.dir.lock()?;
        let (before, wanted) = match self.saved(core) {
            Err(Error::NotAMember) => Default::default(),
            Err(error) => return Err(error),
            Ok(saved) if saved.place.is_some() && saved.keys.epochs() > commit.epoch => {
                return Err(Error::AlreadyAMember(saved.keys.epochs() - 1));
            }
            Ok(saved) => (saved.keys, saved.wanted),
        };
        let Opened {
            staged,
            provider,
            used,
        } = self.open_welcome(core, commit)?;
        let change = Change {
            epoch: commit.epoch,
            by: leaf_member(staged.welcome_sender().map_err(invalid)?)?,
            added: members(staged.members())?,
            removed: Vec::new(),
        };
        if !approve(&change) {
            return Err(Error::Refused);
        }

        let (key, earlier) = welcome_keys(core, commit, &staged, &provider)?;
        let same = earlier.expose().get(..before.0.len());
        if !same.is_some_and(|same| ct_eq(same, &before.0)) {
            return Err(Error::History);
        }
        let state = State {
            keys: Keys(Zeroizing::new(earlier.expose().clone())).and(&key),
            group: staged.into_group(&provider).map_err(invalid)?,
            provider,
            pending: None,
            wanted,
        };
        self.save(&lock, core, state)?;
        if let Some((file, rest)) = used {
            self.dir.edit(&lock, &file, &to_file(&rest)?)?;
        }
        Ok(change)
    }

    fn offered(&self, core: &str, commit: &Commit) -> Result<Vec<Secret<[u8; 32]>>, Error> {
        let opened = self.open_welcome(core, commit)?;
        let (key, earlier) = welcome_keys(core, commit, &opened.staged, &opened.provider)?;
        let all = Keys(Zeroizing::new(earlier.expose().clone())).and(&key);
        Ok((0..all.epochs())
            .filter_map(|epoch| all.of(epoch))
            .collect())
    }

    fn process(
        &self,
        core: &str,
        commit: &Commit,
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error> {
        let lock = self.dir.lock()?;
        let mut state = self.state(core)?;
        let (group, provider) = (&mut state.group, &state.provider);
        let export = |staged: &StagedCommit| {
            core_key(staged.export_secret(provider.crypto(), LABEL, core.as_bytes(), KEY))
        };

        let agreed = |change: &Change| {
            // The server decided whether to take the commit by what it was
            // told.
            let op = &commit.op;
            let by_another = matches!(op, Op::Renew(member) if *member != change.by);
            if change.added != op.added() || change.removed != op.removed() || by_another {
                return Err(invalid("a commit that does not do what it says"));
            }
            approve(change).then_some(()).ok_or(Error::Refused)
        };

        // MLS cannot open a commit its own member made, so that one is known
        // by its bytes.
        let own = state
            .pending
            .take()
            .filter(|own| own.commit == commit.commit);
        if let (Some(own), Some(staged)) = (own, group.pending_commit()) {
            let change = change(group, staged, group.own_leaf_index())?;
            agreed(&change)?;
            let key = export(staged)?;
            group.merge_pending_commit(provider).map_err(invalid)?;
            state.keys = state.keys.and(&key);
            state.wanted.retain(|wanted| wanted.op != own.op);
            self.save(&lock, core, state)?;
            return Ok(change);
        }

        let message: ProtocolMessage = match message(&commit.commit)? {
            MlsMessageBodyIn::PrivateMessage(message) => message.into(),
            _ => return Err(invalid("not a commit")),
        };
        let (at, follows) = (group.epoch().as_u64(), message.epoch().as_u64());
        if at != follows {
            return Err(Error::OutOfOrder { at, follows });
        }
        let processed =
            on_one_thread(|| group.process_message(provider, message))?.map_err(checked)?;
        let Sender::Member(by) = *processed.sender() else {
            return Err(invalid("not from a member"));
        };
        let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
            return Err(invalid("not a commit"));
        };
        let change = change(group, &staged, by)?;
        agreed(&change)?;

        // Of a core it was removed from, a device keeps the keys it had.
        if staged.self_removed() {
            let saved = Saved {
                keys: state.keys,
                place: None,
                wanted: state.wanted,
            };
            self.write(&lock, &core_file(core), &saved)?;
            return Ok(change);
        }

        // Every member checks the keys passed on, because the one they are
        // meant for cannot.
        let key = export(&staged)?;
        let earlier = open_history(core, change.epoch, &key, commit)?;
        if !ct_eq(earlier.expose(), &state.keys.0) {
            return Err(Error::History);
        }
        group
            .merge_staged_commit(provider, *staged)
            .map_err(invalid)?;
        state.keys = state.keys.and(&key);
        self.save(&lock, core, state)?;
        Ok(change)
    }

    fn epoch(&self, core: &str) -> Result<u64, Error> {
        let saved = self.saved(core)?;
        saved.place.ok_or(Error::Removed)?;
        Ok(saved.keys.epochs() - 1)
    }

    fn core_key(&self, core: &str, epoch: u64) -> Result<Secret<[u8; 32]>, Error> {
        let keys = self.saved(core)?.keys;
        keys.of(epoch).ok_or(Error::NoKey(epoch))
    }

    fn fingerprint(&self, core: &str) -> Result<Vec<u8>, Error> {
        let epoch = self.epoch(core)?;
        let key = self.core_key(core, epoch)?;
        Ok(history::fingerprint(core, epoch, &key))
    }

    fn members(&self, core: &str) -> Result<Vec<Member>, Error> {
        members(self.state(core)?.group.members())
    }

    fn set_aside(&self, core: &str) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        let file = core_file(core);
        if self.dir.read(&file)?.is_none() {
            return Err(Error::NotAMember);
        }
        // The file as it is, so that nothing in it can be lost on the way. They
        // are only ever deleted together, so the number is a new one.
        let number = self.dir.list(&old_files(core))?.len();
        let old = format!("{}{number}", old_files(core));
        Ok(self.dir.rename(&lock, &file, &old)?)
    }

    fn old_keys(&self, core: &str, epoch: u64) -> Result<Vec<Secret<[u8; 32]>>, Error> {
        let mut keys = Vec::new();
        for (file, _) in self.dir.list(&old_files(core))? {
            let old = self.read::<Saved>(&file)?;
            keys.extend(old.and_then(|old| old.keys.of(epoch)));
        }
        Ok(keys)
    }

    fn forget(&self, core: &str) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        for (file, _) in self.dir.list(&old_files(core))? {
            self.dir.remove(&lock, &file)?;
        }
        Ok(self.dir.remove(&lock, &core_file(core))?)
    }
}

/// A welcome that was opened, and what is left of the key packages without the one it is
/// for, when that is good for one use.
struct Opened {
    staged: StagedWelcome,
    provider: Provider,
    used: Option<(String, Set)>,
}

/// The key of an epoch, and those of every one before it.
type EpochKeys = (Secret<[u8; KEY]>, Secret<Vec<u8>>);

/// Those of the epoch a welcome is to.
fn welcome_keys(
    core: &str,
    commit: &Commit,
    staged: &StagedWelcome,
    provider: &Provider,
) -> Result<EpochKeys, Error> {
    let key = core_key(staged.export_secret(provider.crypto(), LABEL, core.as_bytes(), KEY))?;
    let earlier = open_history(core, commit.epoch, &key, commit)?;
    Ok((key, earlier))
}

/// A core's file.
#[derive(Serialize, Deserialize)]
struct Saved {
    keys: Keys,
    /// Nothing once the member was removed.
    place: Option<Place>,
    /// What this member was changing, whether or not it still has a place.
    wanted: Vec<Wanted>,
}

/// A member's place in a core's group.
#[derive(Serialize, Deserialize)]
struct Place {
    group: Vec<u8>,
    store: Store,
    pending: Option<Commit>,
}

/// A core a member is in, ready to work with. A change that fails is dropped
/// with it, and the file still has the state before.
struct State {
    keys: Keys,
    group: MlsGroup,
    provider: Provider,
    pending: Option<Commit>,
    wanted: Vec<Wanted>,
}

/// A set of key packages a member left with a core's server, with their secret
/// halves: a file. It is as old as the set.
#[derive(Serialize, Deserialize)]
struct Set {
    /// Those not used yet.
    one_time: Vec<Package>,
    last_resort: Package,
}

#[derive(Serialize, Deserialize)]
struct Package {
    /// What a welcome made with it calls it.
    reference: KeyPackageRef,
    store: Store,
}

impl Set {
    fn public(&self) -> Result<KeyPackages, Error> {
        let one_time = self.one_time.iter().map(Package::public);
        Ok(KeyPackages {
            one_time: one_time.collect::<Result<_, Error>>()?,
            last_resort: self.last_resort.public()?,
            set: self.last_resort.reference.as_slice().to_vec(),
        })
    }
}

impl Package {
    fn public(&self) -> Result<Vec<u8>, Error> {
        let package: Option<KeyPackageBundle> = self.store.key_package(&self.reference)?;
        let package = package.ok_or_else(|| StoreError("a key package is missing".into()))?;
        to_bytes(package.key_package().clone().into())
    }
}

/// The core keys of every epoch from 0 on, one after another.
#[derive(Default)]
struct Keys(Zeroizing<Vec<u8>>);

impl Keys {
    fn epochs(&self) -> u64 {
        (self.0.len() / KEY) as u64
    }

    fn of(&self, epoch: u64) -> Option<Secret<[u8; KEY]>> {
        let epoch = usize::try_from(epoch).ok()?;
        let key = self.0.as_chunks::<KEY>().0.get(epoch)?;
        Some(Secret::new(*key))
    }

    fn and(self, next: &Secret<[u8; KEY]>) -> Keys {
        Keys(Zeroizing::new([&self.0[..], next.expose()].concat()))
    }
}

impl Serialize for Keys {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(out)
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let keys = Zeroizing::new(Vec::<u8>::deserialize(from)?);
        match !keys.is_empty() && keys.len() % KEY == 0 {
            true => Ok(Keys(keys)),
            false => Err(serde::de::Error::custom("the keys are cut short")),
        }
    }
}

/// How the files with key packages begin, whichever core they are for.
const SET: &str = "packages-";

fn core_file(core: &str) -> String {
    let name = sha256(CORE_FILE.over(&[core.as_bytes()]));
    format!("core-{}", hex(&name))
}

/// How the files begin that a core's file was turned into by setting it aside.
/// A number follows.
fn old_files(core: &str) -> String {
    format!("old-{}-", core_file(core))
}

/// What a file has: the format's number, and the value.
fn to_file(value: &impl Serialize) -> Result<Zeroizing<Vec<u8>>, Error> {
    let packed = pack(value)?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(1 + packed.len()));
    bytes.push(FORMAT);
    bytes.extend_from_slice(&packed);
    Ok(bytes)
}

/// From [`CLOCK_SKEW`] ago until so long from now.
fn good_for(lifetime: Duration) -> Lifetime {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_secs();
    Lifetime::init(
        now.saturating_sub(CLOCK_SKEW.as_secs()),
        now + lifetime.as_secs(),
    )
}

/// What went wrong with a message or a key package. That one is not good by this device's
/// clock is said apart: nothing is wrong with whoever made it, and another try does not
/// help. OpenMLS passes that on inside errors that show only its text.
fn checked(why: impl Display) -> Error {
    let why = why.to_string();
    match why.contains("Lifetime is in the ") {
        true => Error::Clock,
        false => Error::Invalid(why),
    }
}

fn invalid(why: impl Display) -> Error {
    Error::Invalid(why.to_string())
}

fn to_bytes(message: MlsMessageOut) -> Result<Vec<u8>, Error> {
    message.to_bytes().map_err(invalid)
}

fn message(bytes: &[u8]) -> Result<MlsMessageBodyIn, Error> {
    let message = MlsMessageIn::tls_deserialize_exact(bytes).map_err(invalid)?;
    Ok(message.extract())
}

fn core_key(exported: Result<Vec<u8>, impl Display>) -> Result<Secret<[u8; KEY]>, Error> {
    let bytes = Zeroizing::new(exported.map_err(invalid)?);
    let key = bytes[..].try_into().expect("it is as long as asked for");
    Ok(Secret::new(key))
}

fn member(credential: &Credential, key: &[u8]) -> Result<Member, Error> {
    let name = BasicCredential::try_from(credential.clone()).map_err(invalid)?;
    Ok(Member {
        name: String::from_utf8(name.identity().to_vec()).map_err(invalid)?,
        key: PublicKey::from_bytes(key).map_err(invalid)?,
    })
}

fn leaf_member(leaf: &LeafNode) -> Result<Member, Error> {
    member(leaf.credential(), leaf.signature_key().as_slice())
}

fn members(all: impl Iterator<Item = openmls::prelude::Member>) -> Result<Vec<Member>, Error> {
    all.map(|m| member(&m.credential, &m.signature_key))
        .collect()
}

/// The earlier keys a commit passes on, if all that its author derived from
/// this epoch's key is right.
fn open_history(
    core: &str,
    epoch: u64,
    key: &Secret<[u8; KEY]>,
    commit: &Commit,
) -> Result<Secret<Vec<u8>>, Error> {
    match commit.fingerprint == history::fingerprint(core, epoch, key) {
        true => history::open(core, epoch, key, &commit.op, &commit.history),
        false => Err(Error::History),
    }
}

/// Who a key package adds, if it does not last longer than members accept.
fn added_member(package: &KeyPackage) -> Result<Member, Error> {
    let lifetime = package.life_time();
    let lasts = lifetime.not_after().saturating_sub(lifetime.not_before());
    if lasts > (LIFETIME + CLOCK_SKEW).as_secs() {
        return Err(invalid("a key package for longer than a year"));
    }
    leaf_member(package.leaf_node())
}

/// What a commit does. MLS has more kinds than a core uses; a commit with any
/// other is refused, whoever made it.
fn change(group: &MlsGroup, staged: &StagedCommit, by: LeafNodeIndex) -> Result<Change, Error> {
    let at = |index| {
        let leaf = group.member_at(index);
        let leaf = leaf.ok_or_else(|| invalid("no such member"))?;
        member(&leaf.credential, &leaf.signature_key)
    };
    let by = at(by)?;
    if let Some(leaf) = staged.update_path_leaf_node() {
        if leaf_member(leaf)? != by {
            return Err(invalid(
                "a commit that gives its author another name or key",
            ));
        }
    }
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    for proposal in staged.queued_proposals() {
        match proposal.proposal() {
            Proposal::Add(add) => added.push(added_member(add.key_package())?),
            Proposal::Remove(remove) => removed.push(at(remove.removed())?),
            _ => return Err(invalid("a commit that does more than add and remove")),
        }
    }
    Ok(Change {
        epoch: staged.epoch().as_u64(),
        by,
        added,
        removed,
    })
}

/// OpenMLS hands parts of a commit to rayon, which starts a thread for each
/// processor the first time and keeps them. Here it gets one thread, for the
/// length of the call.
fn on_one_thread<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T, Error> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
    // No thread to be had is the machine's trouble, not the message's.
    let pool = pool.map_err(|_| crag_crypto::Error::Backend)?;
    Ok(pool.install(work))
}

/// What a member could send that this crate never makes, and what time does.
#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::ed25519::SigningKey;
    use crag_crypto::encoding::unhex;
    use openmls::prelude::{
        CommitBuilder, Extensions, Initial, LeafNodeParameters, PURE_PLAINTEXT_WIRE_FORMAT_POLICY,
    };

    const CORE: &str = "acme/notes";

    struct Device {
        dir: tempfile::TempDir,
        keys: OpenMls,
    }

    fn device(name: &str) -> Device {
        with_key(name, SigningKey::generate().unwrap())
    }

    fn with_key(name: &str, key: SigningKey) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let keys = OpenMls::open(dir.path(), name, key).unwrap();
        Device { dir, keys }
    }

    fn all(_: &Change) -> bool {
        true
    }

    fn follow(device: &Device, commit: &Commit) -> Result<Change, Error> {
        device.keys.process(CORE, commit, &all)
    }

    fn join(device: &Device, commit: &Commit) -> Result<Change, Error> {
        device.keys.join(CORE, commit, &all)
    }

    fn package(device: &Device, lifetime: Duration) -> Vec<u8> {
        let lock = device.keys.dir.lock().unwrap();
        let set = device.keys.new_set(&lock, CORE, lifetime).unwrap();
        set.public().unwrap().one_time.remove(0)
    }

    /// Makes the device's key packages older than they are.
    fn older(device: &Device, by: Duration) {
        for (file, age) in device.keys.dir.list(SET).unwrap() {
            let file = std::fs::File::options()
                .write(true)
                .open(device.dir.path().join(file));
            let time = std::time::SystemTime::now() - age.unwrap() - by;
            file.unwrap().set_modified(time).unwrap();
        }
    }

    /// `by` adds `new` with a key package that lasts for `lifetime`.
    fn add(by: &Device, new: &Device, lifetime: Duration) -> Commit {
        let commit = add_with(by, new, &package(new, lifetime));
        follow(by, &commit).unwrap();
        commit
    }

    fn add_with(by: &Device, new: &Device, package: &[u8]) -> Commit {
        let at = by.keys.epoch(CORE).unwrap();
        let commit = by.keys.add_member(CORE, at, &new.keys.member(), package);
        commit.unwrap()
    }

    /// Emily starts the core and adds Ben.
    fn two() -> (Device, Device) {
        let (emily, ben) = (device("emily"), device("ben"));
        emily.keys.create(CORE).unwrap();
        join(&ben, &add(&emily, &ben, LIFETIME)).unwrap();
        (emily, ben)
    }

    /// A commit by `by` that says it does `op`, with whatever `build` puts in
    /// it, and a history that is right unless `earlier` says otherwise.
    fn forge(
        by: &Device,
        op: Op,
        earlier: Option<&[u8]>,
        build: impl for<'a> FnOnce(CommitBuilder<'a, Initial>) -> CommitBuilder<'a, Initial>,
    ) -> Commit {
        let mut state = by.keys.state(CORE).unwrap();
        let provider = &state.provider;
        let made = build(state.group.commit_builder())
            .load_psks(provider.storage())
            .unwrap()
            .build(
                provider.rand(),
                provider.crypto(),
                &by.keys.signing(),
                |_| true,
            )
            .unwrap()
            .stage_commit(provider)
            .unwrap();
        let staged = state.group.pending_commit().unwrap();
        let key = staged.export_secret(provider.crypto(), LABEL, CORE.as_bytes(), KEY);
        let (epoch, key) = (staged.epoch().as_u64(), core_key(key).unwrap());
        let earlier = earlier.unwrap_or(&state.keys.0);
        Commit {
            epoch,
            commit: to_bytes(made.into_commit()).unwrap(),
            welcome: None,
            history: history::seal(CORE, epoch, &key, &op, earlier).unwrap(),
            fingerprint: history::fingerprint(CORE, epoch, &key),
            op,
        }
    }

    fn refused(result: Result<Change, Error>, why: &str) {
        match result {
            Err(Error::Invalid(text)) => assert!(text.contains(why), "{text}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_member_cannot_take_another_name() {
        let (emily, ben) = two();
        let mut credential = ben.keys.credential();
        credential.credential = emily.keys.credential().credential;
        let commit = forge(&ben, Op::Remove(emily.keys.member()), None, |commit| {
            let leaf = LeafNodeParameters::builder().with_credential_with_key(credential);
            commit.leaf_node_parameters(leaf.build())
        });
        refused(follow(&emily, &commit), "another name or key");
    }

    #[test]
    fn a_commit_does_what_it_says_and_no_more() {
        let (emily, ben) = two();
        let (cat, dan) = (device("cat"), device("dan"));
        let says = |device: &Device| Op::Add(device.keys.member());
        let commit = forge(&ben, says(&cat), None, |commit| {
            let none = Extensions::empty();
            commit.propose_group_context_extensions(none).unwrap()
        });
        refused(follow(&emily, &commit), "more than add and remove");

        // Nothing but new keys for its author, someone else, and two at once.
        let [cats, dans] = [&cat, &dan].map(|device| validated(&package(device, LIFETIME)));
        for adds in [vec![], vec![dans.clone()], vec![cats.clone(), dans]] {
            let commit = forge(&ben, says(&cat), None, |commit| {
                commit.propose_adds(adds).force_self_update(true)
            });
            refused(follow(&emily, &commit), "does not do what it says");
        }
        let removes = Op::Remove(cat.keys.member());
        let commit = forge(&ben, removes, None, |commit| {
            commit.propose_adds([cats.clone()])
        });
        refused(follow(&emily, &commit), "does not do what it says");
        // It says that it is the next key for the same members.
        let renews = |by: &Device| Op::Renew(by.keys.member());
        let adds = forge(&ben, renews(&ben), None, |commit| {
            commit.propose_adds([cats.clone()])
        });
        let another = forge(&ben, renews(&emily), None, |commit| {
            commit.force_self_update(true)
        });
        for commit in [adds, another] {
            refused(follow(&emily, &commit), "does not do what it says");
        }
        assert_eq!(emily.keys.epoch(CORE).unwrap(), 1);

        let commit = forge(&ben, says(&cat), None, |commit| commit.propose_adds([cats]));
        let change = follow(&emily, &commit).unwrap();
        assert_eq!(change.by, ben.keys.member());
        assert_eq!(change.added, [cat.keys.member()]);
    }

    fn validated(package: &[u8]) -> KeyPackage {
        let MlsMessageBodyIn::KeyPackage(package) = message(package).unwrap() else {
            panic!("a key package is a key package");
        };
        let package = package.validate(Provider::default().crypto(), ProtocolVersion::Mls10);
        package.unwrap()
    }

    #[test]
    fn a_commit_is_never_sent_in_the_open() {
        let (emily, ben) = two();
        let lock = ben.keys.dir.lock().unwrap();
        let mut state = ben.keys.state(CORE).unwrap();
        let open = MlsGroupJoinConfig::builder()
            .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
            .build();
        let store = &state.provider.store;
        state.group.set_configuration(store, &open).unwrap();
        ben.keys.save(&lock, CORE, state).unwrap();
        let op = Op::Remove(emily.keys.member());
        let commit = forge(&ben, op, None, |commit| commit.force_self_update(true));
        refused(follow(&emily, &commit), "not a commit");
    }

    /// The new member could not tell, so everyone else does.
    #[test]
    fn a_member_cannot_pass_on_false_keys() {
        let (emily, ben) = two();
        let cat = device("cat");
        let package = validated(&package(&cat, LIFETIME));
        let forge = |earlier| {
            forge(&ben, Op::Add(cat.keys.member()), earlier, |commit| {
                commit.propose_adds([package.clone()])
            })
        };
        for false_keys in [&[7; 2 * KEY][..], &[7; KEY], &[]] {
            let commit = forge(Some(false_keys));
            assert!(matches!(follow(&emily, &commit), Err(Error::History)));
        }
        // Nor a fingerprint by which everyone would seem to be elsewhere.
        let mut commit = forge(None);
        commit.fingerprint[0] ^= 1;
        assert!(matches!(follow(&emily, &commit), Err(Error::History)));
        assert_eq!(emily.keys.epoch(CORE).unwrap(), 1);
    }

    /// Everything a removed member has, tried on everything that came after.
    #[test]
    fn a_removed_members_keys_open_nothing_later() {
        let (emily, _ben) = two();
        let cat = device("cat");
        join(&cat, &add(&emily, &cat, LIFETIME)).unwrap();
        let mut state = cat.keys.state(CORE).unwrap();

        let removal = emily
            .keys
            .remove_member(CORE, 2, &cat.keys.member())
            .unwrap();
        follow(&emily, &removal).unwrap();
        let addition = add(&emily, &device("dan"), LIFETIME);
        for commit in [&removal, &addition] {
            for key in state.keys.0.as_chunks::<KEY>().0 {
                let key = Secret::new(*key);
                let Commit { epoch, op, .. } = commit;
                let opened = history::open(CORE, *epoch, &key, op, &commit.history);
                assert!(matches!(opened, Err(Error::History)));
            }
        }
        // MLS says she is out, and exports no key to a program that does not
        // look: the new secret was not encrypted to her.
        let MlsMessageBodyIn::PrivateMessage(message) = message(&removal.commit).unwrap() else {
            panic!("a commit is a private message");
        };
        let processed = state.group.process_message(&state.provider, message);
        let ProcessedMessageContent::StagedCommitMessage(staged) =
            processed.unwrap().into_content()
        else {
            panic!("a commit is a commit");
        };
        assert!(staged.self_removed());
        assert!(staged
            .export_secret(state.provider.crypto(), LABEL, CORE.as_bytes(), KEY)
            .is_err());
    }

    #[test]
    fn a_key_package_lasts_a_year_at_most() {
        let (emily, ben) = two();
        let dan = device("dan");
        let package = package(&dan, LIFETIME * 2);
        let added = emily.keys.add_member(CORE, 1, &dan.keys.member(), &package);
        refused(added.map(|_| unreachable!()), "longer than a year");

        // Whoever adds it all the same is not followed.
        let package = validated(&package);
        let commit = forge(&ben, Op::Add(dan.keys.member()), None, |commit| {
            commit.propose_adds([package])
        });
        refused(follow(&emily, &commit), "longer than a year");
    }

    /// Ben's key package runs out after he was added. That keeps nobody out
    /// but a device that was off all the while, and it can be added again.
    #[test]
    fn a_core_outlives_its_members_key_packages() {
        let (emily, megan) = two();
        let ben = device("ben 2");
        let late = add(&emily, &ben, Duration::from_secs(2));
        join(&ben, &late).unwrap();
        std::thread::sleep(Duration::from_secs(3));

        let expired = package(&ben, Duration::ZERO);
        let again = emily.keys.add_member(CORE, 2, &ben.keys.member(), &expired);
        assert!(matches!(again, Err(Error::Clock)));

        let dan = device("dan");
        let commit = add(&emily, &dan, LIFETIME);
        join(&dan, &commit).unwrap();
        follow(&ben, &commit).unwrap();

        assert!(matches!(follow(&megan, &late), Err(Error::Clock)));
        let removal = emily
            .keys
            .remove_member(CORE, 3, &megan.keys.member())
            .unwrap();
        for device in [&emily, &ben, &dan] {
            follow(device, &removal).unwrap();
        }
        join(&megan, &add(&emily, &megan, LIFETIME)).unwrap();
        assert_eq!(megan.keys.epoch(CORE).unwrap(), 5);
        for epoch in 0..=5 {
            let [a, b] = [&emily, &megan].map(|d| d.keys.core_key(CORE, epoch).unwrap());
            assert_eq!(a.expose(), b.expose());
        }
    }

    #[test]
    fn a_last_resort_stays_for_as_long_as_it_lasts() {
        let (emily, ben) = (device("emily"), device("ben"));
        let leaves = |set: &[u8], left| ben.keys.key_packages(CORE, set, left).unwrap();
        let first = leaves(b"", 0).unwrap();
        assert_eq!(leaves(&first.set, 1), None);

        // It serves more than once.
        let join = || {
            for device in [&emily, &ben] {
                device.keys.forget(CORE).unwrap();
            }
            emily.keys.create(CORE).unwrap();
            join(&ben, &add_with(&emily, &ben, &first.last_resort))
        };
        join().unwrap();
        join().unwrap();

        // After three months it is time for another. Whoever has the old one
        // can still add Ben with it, until it runs out.
        older(&ben, CURRENT);
        let second = leaves(&first.set, 1).unwrap();
        assert_ne!(second.set, first.set);
        assert_eq!(leaves(&second.set, 1), None);
        join().unwrap();
        older(&ben, LIFETIME - CURRENT);
        assert!(leaves(&second.set, 1).is_some());
        refused(join(), "no key package of this device");
        assert_eq!(ben.keys.dir.list(SET).unwrap().len(), 2);
    }

    /// One server says that it has no key packages, whatever it is given.
    /// Another says that they are used up as soon as it has them, which a
    /// member who takes them all brings about with an honest one.
    #[test]
    fn nobody_fills_a_disk_with_key_packages() {
        const OTHER: &str = "acme/other";
        let (emily, ben) = (device("emily"), device("ben"));
        let leaves = |set: &[u8]| ben.keys.key_packages(CORE, set, 0).unwrap();
        let sets = || ben.keys.dir.list(SET).unwrap().len();
        let first = leaves(b"").unwrap();
        for _ in 0..50 {
            assert_eq!(leaves(b""), Some(first.clone()));
        }
        assert_eq!(sets(), 1);

        let other = ben.keys.key_packages(OTHER, b"", 0).unwrap().unwrap();
        let mut last = first.clone();
        for _ in 0..20 {
            assert_eq!(leaves(&last.set), None);
            older(&ben, USED_UP);
            let next = leaves(&last.set).unwrap();
            assert_ne!(next.set, last.set);
            last = next;
        }
        assert_eq!(sets(), SETS + 1);

        // What the server handed out last is still good, and so is what it has
        // for a core where nothing of this happened.
        for (core, package) in [(CORE, &last.last_resort), (OTHER, &other.one_time[0])] {
            emily.keys.create(core).unwrap();
            let commit = emily.keys.add_member(core, 0, &ben.keys.member(), package);
            ben.keys.join(core, &commit.unwrap(), &all).unwrap();
        }
    }

    /// The server lost its database, and is given again what it had, but for
    /// what was used: a welcome made with that could not be opened.
    #[test]
    fn a_used_key_package_is_not_left_again() {
        let (emily, ben) = (device("emily"), device("ben"));
        let leaves = |set: &[u8], left| ben.keys.key_packages(CORE, set, left).unwrap();
        let first = leaves(b"", 0).unwrap();
        older(&ben, CURRENT - USED_UP);
        emily.keys.create(CORE).unwrap();
        join(&ben, &add_with(&emily, &ben, &first.one_time[0])).unwrap();
        let again = KeyPackages {
            one_time: vec![first.one_time[1].clone()],
            ..first.clone()
        };
        assert_eq!(leaves(b"", 0), Some(again));
        // The set is as old as it was.
        assert_eq!(leaves(&first.set, 1), None);
        older(&ben, USED_UP);
        assert!(leaves(&first.set, 1).is_some());
    }

    /// A key package made by a clock that is `ahead` of this one.
    fn made_ahead(device: &Device, ahead: Duration) -> Vec<u8> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let from = (now + ahead).as_secs() - CLOCK_SKEW.as_secs();
        let provider = Provider::default();
        let package = KeyPackage::builder()
            .key_package_lifetime(Lifetime::init(from, (now + ahead + LIFETIME).as_secs()))
            .leaf_node_capabilities(Capabilities::for_provider(provider.crypto()))
            .build(
                device.keys.suite,
                &provider,
                &device.keys.signing(),
                device.keys.credential(),
            )
            .unwrap();
        to_bytes(MlsMessageOut::from(package.into_key_package())).unwrap()
    }

    /// One computer in the team is hours slow, or the one that comes is hours fast. Nobody
    /// is left behind for that. Where the clocks are days apart it is said that they are.
    #[test]
    fn a_clock_that_is_hours_off_leaves_nobody_behind() {
        let hours = |n: u64| Duration::from_secs(n * 3600);
        let (emily, ben) = two();
        let cat = device("cat");
        let added = add_with(&emily, &cat, &made_ahead(&cat, hours(30)));
        follow(&ben, &added).unwrap();
        assert_eq!(ben.keys.members(CORE).unwrap().len(), 3);

        let dan = device("dan");
        let fast = made_ahead(&dan, hours(50));
        emily.keys.process(CORE, &added, &all).unwrap();
        let refused = emily
            .keys
            .add_member(CORE, added.epoch, &dan.keys.member(), &fast);
        assert!(matches!(refused, Err(Error::Clock)), "{refused:?}");
        let old = made_ahead(&dan, hours(0));
        assert!(emily
            .keys
            .add_member(CORE, added.epoch, &dan.keys.member(), &old)
            .is_ok());
    }

    #[test]
    fn a_directory_is_for_one_name_and_key() {
        let (emily, ben) = two();
        let dan = device("dan");
        let package = package(&ben, LIFETIME);
        let place = |device: &Device| device.dir.path().to_owned();
        let key = |seed| SigningKey::from_seed(&[seed; 32]).unwrap();
        let other = OpenMls::open(&place(&emily), "emily", key(9)).unwrap();
        let remove = other.remove_member(CORE, 1, &ben.keys.member());
        assert!(matches!(remove, Err(Error::Storage(_))));
        assert!(matches!(other.members(CORE), Err(Error::Storage(_))));
        // The keys it has are still there to read with.
        assert!(other.core_key(CORE, 1).is_ok());

        // A key package made before the change does not let the new one in, and
        // is not left as the new one's.
        dan.keys.create(CORE).unwrap();
        let commit = dan.keys.add_member(CORE, 0, &ben.keys.member(), &package);
        let commit = commit.unwrap();
        ben.keys.forget(CORE).unwrap();
        let other = OpenMls::open(&place(&ben), "ben", key(9)).unwrap();
        refused(
            other.join(CORE, &commit, &all),
            "no key package of this device",
        );
        let leaves = |keys: &OpenMls| keys.key_packages(CORE, b"", 0).unwrap().unwrap();
        assert_ne!(leaves(&ben.keys).set, leaves(&other).set);
        join(&ben, &commit).unwrap();
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        let (emily, _ben) = two();
        let file = core_file(CORE);
        let whole = emily.keys.dir.read(&file).unwrap().unwrap();
        let other_format = [&[FORMAT + 1], &whole[1..]].concat();
        for bytes in [&[], &whole[..whole.len() / 2], &other_format[..]] {
            let lock = emily.keys.dir.lock().unwrap();
            emily.keys.dir.write(&lock, &file, bytes).unwrap();
            drop(lock);
            assert!(matches!(emily.keys.epoch(CORE), Err(Error::Storage(_))));
            assert!(matches!(emily.keys.create(CORE), Err(Error::Storage(_))));
        }
    }

    const SAVED: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/vectors/saved-state-1.json"
    );

    fn ben_as_saved() -> Device {
        with_key("ben", SigningKey::from_seed(&[2; 32]).unwrap())
    }

    /// Everyone else judges Ben's commit, so his own device does too. It would
    /// otherwise be alone where it goes.
    #[test]
    fn a_device_judges_its_own_commit_like_another() {
        let (emily, ben) = two();
        let dan = device("dan");
        let commit = add_with(&ben, &dan, &package(&dan, LIFETIME));
        let shown = std::cell::RefCell::new(None);
        let no = |change: &Change| {
            *shown.borrow_mut() = Some(change.clone());
            false
        };
        for device in [&emily, &ben] {
            let refused = device.keys.process(CORE, &commit, &no);
            assert!(matches!(refused, Err(Error::Refused)));
            assert_eq!(shown.take().unwrap().by, ben.keys.member());
        }
        assert_eq!(ben.keys.epoch(CORE).unwrap(), 1);
        assert_eq!(ben.keys.pending(CORE).unwrap(), Some(commit.clone()));
        // Nor does the server tell it that it did something else.
        let lie = Commit {
            op: Op::Remove(emily.keys.member()),
            ..commit.clone()
        };
        refused(follow(&ben, &lie), "does not do what it says");
        let wants = || ben.keys.wanted(CORE).unwrap();
        assert_eq!((wants().len(), &wants()[0].op), (1, &commit.op));
        follow(&ben, &commit).unwrap();
        assert_eq!(wants(), []);
    }

    /// A member's file as the first version wrote it, and the commit that came
    /// next. OpenMLS says how most of the file is laid out: if another version
    /// of it reads this one wrongly, the format needs a new number and a way
    /// over, or every device has to be added again.
    #[test]
    fn a_file_saved_by_the_first_version_still_works() {
        let saved = std::fs::read(SAVED).unwrap();
        let saved: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&saved).unwrap();
        let get = |name: &str| unhex(&saved[name]).unwrap();
        let ben = ben_as_saved();
        let lock = ben.keys.dir.lock().unwrap();
        ben.keys
            .dir
            .write(&lock, &core_file(CORE), &get("file"))
            .unwrap();
        drop(lock);

        assert_eq!(ben.keys.epoch(CORE).unwrap(), 2);
        let key = Secret::new(get("key").try_into().unwrap());
        let commit = Commit {
            epoch: 3,
            op: Op::Remove(ben.keys.members(CORE).unwrap()[2].clone()),
            commit: get("commit"),
            welcome: None,
            history: get("history"),
            fingerprint: history::fingerprint(CORE, 3, &key),
        };
        assert_eq!(follow(&ben, &commit).unwrap().removed[0].name, "cat");
        let key = ben.keys.core_key(CORE, 3).unwrap();
        assert_eq!(key.expose().to_vec(), get("key"));
    }

    #[test]
    #[ignore = "writes the file the test above reads: for a new FORMAT only"]
    fn save_a_file_for_later_versions() {
        let (emily, ben, cat) = (device("emily"), ben_as_saved(), device("cat"));
        emily.keys.create(CORE).unwrap();
        join(&ben, &add(&emily, &ben, LIFETIME)).unwrap();
        follow(&ben, &add(&emily, &cat, LIFETIME)).unwrap();
        let file = ben.keys.dir.read(&core_file(CORE)).unwrap().unwrap();
        let commit = emily
            .keys
            .remove_member(CORE, 2, &cat.keys.member())
            .unwrap();
        follow(&emily, &commit).unwrap();
        let key = emily.keys.core_key(CORE, 3).unwrap();
        let saved = std::collections::BTreeMap::from([
            ("file", hex(&file)),
            ("commit", hex(&commit.commit)),
            ("history", hex(&commit.history)),
            ("key", hex(key.expose())),
        ]);
        let saved = serde_json::to_string_pretty(&saved).unwrap() + "\n";
        std::fs::write(SAVED, saved).unwrap();
    }
}
