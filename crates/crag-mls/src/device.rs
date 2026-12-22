//! [`GroupKeys`] over OpenMLS, with its state in a directory.

use crate::disk::{Dir, Lock};
use crate::history::{self, KEY};
use crate::provider::{Provider, Signing};
use crate::storage::{pack, unpack, Store, StoreError};
use crate::{Change, Commit, Error, GroupKeys, KeyPackages, Member, MemberKey, Op};
use crag_crypto::encoding::hex;
use crag_crypto::{ct_eq, sha256, Domain, Secret};
use openmls::prelude::tls_codec::Deserialize as _;
use openmls::prelude::{
    BasicCredential, Capabilities, Credential, CredentialWithKey, GroupId, KeyPackage, LeafNode,
    LeafNodeIndex, Lifetime, MlsGroup, MlsGroupJoinConfig, MlsMessageBodyIn, MlsMessageIn,
    MlsMessageOut, OpenMlsProvider, ProcessedMessageContent, Proposal, ProtocolMessage,
    ProtocolVersion, Sender, StagedCommit, StagedWelcome,
};
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::path::Path;
use std::time::Duration;
use zeroize::Zeroizing;

/// The exporter's label. The context is the core's name.
const LABEL: &str = "crag core key";

/// Names the file of a core.
const CORE_FILE: Domain = Domain::new("crag-mls/core-file/v1");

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
/// welcome made with it may be waiting, and new key packages are for one core:
/// for the others the server still hands out the old ones.
const LIFETIME: Duration = Duration::from_secs(365 * 24 * 3600);

/// How old a set of key packages gets before a new one takes its place.
const CURRENT: Duration = Duration::from_secs(90 * 24 * 3600);

/// One-time key packages in a set: one for the addition, and one for a member
/// who asks at the same time and comes second. A set is for one core.
const ONE_TIME: usize = 2;

/// How far a clock may be behind the one that made a key package. OpenMLS
/// adds it before the start.
const CLOCK_SKEW: Duration = Duration::from_secs(3600);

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
    key: MemberKey,
}

impl OpenMls {
    /// Opens a member's directory, or makes it, readable by the current user
    /// only. `name` and `key` are how the cores know this member; the key is
    /// not stored here, and must be the same each time.
    pub fn open(dir: &Path, name: &str, key: MemberKey) -> Result<OpenMls, Error> {
        Ok(OpenMls {
            dir: Dir::open(dir)?,
            name: name.to_owned(),
            key,
        })
    }

    fn credential(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: BasicCredential::new(self.name.as_bytes().to_vec()).into(),
            signature_key: self.key.public().into(),
        }
    }

    /// Makes a key package of a kind, [`PACKAGE`] or [`LAST_RESORT`], and saves
    /// its secret half. Returns its reference and itself.
    fn new_key_package(
        &self,
        lock: &Lock,
        kind: &str,
        lifetime: Duration,
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let provider = Provider::default();
        let package = KeyPackage::builder()
            .key_package_lifetime(Lifetime::new(lifetime.as_secs()))
            .leaf_node_capabilities(Capabilities::for_provider(provider.crypto()))
            .build(
                self.key.suite(),
                &provider,
                &Signing(&self.key),
                self.credential(),
            )
            .map_err(invalid)?
            .into_key_package();

        // Each has a file of its own, which joining a core turns into the
        // core's file.
        let reference = package.hash_ref(provider.crypto()).map_err(invalid)?;
        let reference = reference.as_slice().to_vec();
        self.write(lock, &package_file(kind, &reference), &provider.store)?;
        Ok((reference, to_bytes(package.into())?))
    }

    fn write(&self, lock: &Lock, file: &str, value: &impl Serialize) -> Result<(), Error> {
        let packed = pack(value)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(1 + packed.len()));
        bytes.push(FORMAT);
        bytes.extend_from_slice(&packed);
        Ok(self.dir.write(lock, file, &bytes)?)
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
        };
        self.write(lock, &core_file(core), &saved)
    }

    /// Makes a commit and saves it as pending.
    fn commit(
        &self,
        lock: &Lock,
        core: &str,
        mut state: State,
        op: Op,
        add: Option<KeyPackage>,
        remove: Option<LeafNodeIndex>,
    ) -> Result<Commit, Error> {
        let (group, provider) = (&mut state.group, &state.provider);
        // A removal always gives the members left a fresh secret (RFC 9420,
        // section 12.4). An addition does not need one, and without it the
        // commit does not grow with the group.
        let made = on_one_thread(|| {
            group
                .commit_builder()
                .propose_adds(add)
                .propose_removals(remove)
                .load_psks(provider.storage())
                .map_err(invalid)?
                .create_group_info(false)
                .build(
                    provider.rand(),
                    provider.crypto(),
                    &Signing(&self.key),
                    |_| true,
                )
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
}

impl GroupKeys for OpenMls {
    fn member(&self) -> Member {
        Member {
            name: self.name.clone(),
            key: self.key.public(),
        }
    }

    fn key_packages(&self) -> Result<KeyPackages, Error> {
        let lock = self.dir.lock()?;
        for kind in [PACKAGE, LAST_RESORT] {
            self.dir.remove_older(&lock, kind, LIFETIME)?;
        }
        let one_time = (0..ONE_TIME)
            .map(|_| Ok(self.new_key_package(&lock, PACKAGE, LIFETIME)?.1))
            .collect::<Result<_, Error>>()?;
        // A last resort is a key package like any other. The server is told
        // which it is, and here its file's name says so.
        let (set, last_resort) = self.new_key_package(&lock, LAST_RESORT, LIFETIME)?;
        Ok(KeyPackages {
            one_time,
            last_resort,
            set,
        })
    }

    fn is_current(&self, set: &[u8]) -> Result<bool, Error> {
        let age = self.dir.age(&package_file(LAST_RESORT, set))?;
        Ok(age.is_some_and(|age| age < CURRENT))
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
            .ciphersuite(self.key.suite())
            .use_ratchet_tree_extension(true)
            .with_capabilities(Capabilities::for_provider(provider.crypto()))
            .lifetime(Lifetime::new(LIFETIME.as_secs()))
            .build(&provider, &Signing(&self.key), self.credential())
            .map_err(invalid)?;
        let key = core_key(group.export_secret(provider.crypto(), LABEL, core.as_bytes(), KEY))?;
        let state = State {
            keys: Keys::default().and(&key),
            group,
            provider,
            pending: None,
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
            .map_err(invalid)?;
        if added_member(&package)? != *member {
            return Err(Error::Refused);
        }
        self.commit(
            &lock,
            core,
            state,
            Op::Add(member.clone()),
            Some(package),
            None,
        )
    }

    fn remove_member(&self, core: &str, at: u64, member: &Member) -> Result<Commit, Error> {
        let lock = self.dir.lock()?;
        let state = self.free(core, at)?;
        let leaf = state
            .group
            .members()
            .find(|m| m.signature_key == member.key)
            .filter(|m| m.credential.serialized_content() == member.name.as_bytes())
            .ok_or_else(|| invalid("no such member"))?;
        let op = Op::Remove(member.clone());
        self.commit(&lock, core, state, op, None, Some(leaf.index))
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

    fn join(
        &self,
        core: &str,
        commit: &Commit,
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error> {
        let lock = self.dir.lock()?;
        let before = match self.saved(core) {
            Err(Error::NotAMember) => Keys::default(),
            Err(error) => return Err(error),
            Ok(saved) if saved.place.is_some() && saved.keys.epochs() > commit.epoch => {
                return Err(Error::AlreadyAMember(saved.keys.epochs() - 1));
            }
            Ok(saved) => saved.keys,
        };
        let welcome = commit.welcome.as_deref().unwrap_or_default();
        let MlsMessageBodyIn::Welcome(welcome) = message(welcome)? else {
            return Err(invalid("not a welcome"));
        };
        let mut package = None;
        for secrets in welcome.secrets() {
            for kind in [PACKAGE, LAST_RESORT] {
                let file = package_file(kind, secrets.new_member().as_slice());
                if let Some(store) = self.read::<Store>(&file)? {
                    package = Some((kind, file, store));
                }
            }
        }
        let Some((kind, file, store)) = package else {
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
        let epoch = context.epoch().as_u64();
        if epoch != commit.epoch {
            return Err(invalid("the welcome is to another epoch than it says"));
        }
        // `approve` may go by what the server says was done.
        if commit.op != Op::Add(self.member()) {
            return Err(invalid("a commit that does not do what it says"));
        }
        let change = Change {
            epoch,
            by: leaf_member(staged.welcome_sender().map_err(invalid)?)?,
            added: members(staged.members())?,
            removed: Vec::new(),
        };
        if !approve(&change) {
            return Err(Error::Refused);
        }

        let key = core_key(staged.export_secret(provider.crypto(), LABEL, core.as_bytes(), KEY))?;
        let earlier = open_history(core, epoch, &key, commit)?;
        let same = earlier.expose().get(..before.0.len());
        if !same.is_some_and(|same| ct_eq(same, &before.0)) {
            return Err(Error::History);
        }
        let state = State {
            keys: Keys(Zeroizing::new(earlier.expose().clone())).and(&key),
            group: staged.into_group(&provider).map_err(invalid)?,
            provider,
            pending: None,
        };
        self.save(&lock, core, state)?;
        if kind == PACKAGE {
            self.dir.remove(&lock, &file)?;
        }
        Ok(change)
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

        // MLS cannot open a commit its own member made, so that one is known
        // by its bytes. It was checked when it was made.
        let own = state
            .pending
            .take()
            .filter(|own| own.commit == commit.commit);
        if let (Some(_), Some(staged)) = (own, group.pending_commit()) {
            let change = change(group, staged, group.own_leaf_index())?;
            let key = export(staged)?;
            group.merge_pending_commit(provider).map_err(invalid)?;
            state.keys = state.keys.and(&key);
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
            on_one_thread(|| group.process_message(provider, message))?.map_err(invalid)?;
        let Sender::Member(by) = *processed.sender() else {
            return Err(invalid("not from a member"));
        };
        let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
            return Err(invalid("not a commit"));
        };
        let change = change(group, &staged, by)?;
        // The server decided whether to take the commit by what it was told.
        let (added, removed) = match &commit.op {
            Op::Add(member) => (std::slice::from_ref(member), &[][..]),
            Op::Remove(member) => (&[][..], std::slice::from_ref(member)),
        };
        if change.added != added || change.removed != removed {
            return Err(invalid("a commit that does not do what it says"));
        }
        if !approve(&change) {
            return Err(Error::Refused);
        }

        // Of a core it was removed from, a device keeps the keys it had.
        if staged.self_removed() {
            let saved = Saved {
                keys: state.keys,
                place: None,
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
        let key = usize::try_from(epoch)
            .ok()
            .and_then(|epoch| keys.0.as_chunks::<KEY>().0.get(epoch));
        key.map(|key| Secret::new(*key)).ok_or(Error::NoKey(epoch))
    }

    fn members(&self, core: &str) -> Result<Vec<Member>, Error> {
        members(self.state(core)?.group.members())
    }

    fn forget(&self, core: &str) -> Result<(), Error> {
        let lock = self.dir.lock()?;
        Ok(self.dir.remove(&lock, &core_file(core))?)
    }
}

/// A core's file.
#[derive(Serialize, Deserialize)]
struct Saved {
    keys: Keys,
    /// Nothing once the member was removed.
    place: Option<Place>,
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
}

/// The core keys of every epoch from 0 on, one after another.
#[derive(Default)]
struct Keys(Zeroizing<Vec<u8>>);

impl Keys {
    fn epochs(&self) -> u64 {
        (self.0.len() / KEY) as u64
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

/// The two kinds of key packages, as their files' names begin.
const PACKAGE: &str = "package-";
const LAST_RESORT: &str = "last-resort-";

fn package_file(kind: &str, reference: &[u8]) -> String {
    format!("{kind}{}", hex(reference))
}

fn core_file(core: &str) -> String {
    let name = sha256(CORE_FILE.over(&[core.as_bytes()]));
    format!("core-{}", hex(&name))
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
        key: key.to_vec(),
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
        let keys = OpenMls::open(dir.path(), name, MemberKey::Ed25519(key)).unwrap();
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
        let made = device.keys.new_key_package(&lock, PACKAGE, lifetime);
        made.unwrap().1
    }

    /// `by` adds `new` with a key package that lasts for `lifetime`.
    fn add(by: &Device, new: &Device, lifetime: Duration) -> Commit {
        let package = package(new, lifetime);
        let at = by.keys.epoch(CORE).unwrap();
        let commit = by.keys.add_member(CORE, at, &new.keys.member(), &package);
        let commit = commit.unwrap();
        follow(by, &commit).unwrap();
        commit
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
                &Signing(&by.keys.key),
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
        assert!(matches!(again, Err(Error::Invalid(_))));

        let dan = device("dan");
        let commit = add(&emily, &dan, LIFETIME);
        join(&dan, &commit).unwrap();
        follow(&ben, &commit).unwrap();

        assert!(matches!(follow(&megan, &late), Err(Error::Invalid(_))));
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
        assert!(!ben.keys.is_current(b"").unwrap());
        let first = ben.keys.key_packages().unwrap();
        assert!(ben.keys.is_current(&first.set).unwrap());
        assert!(!emily.keys.is_current(&first.set).unwrap());

        // It is good for more than one core.
        let join = |core: &str| {
            emily.keys.create(core).unwrap();
            let package = &first.last_resort;
            let commit = emily.keys.add_member(core, 0, &ben.keys.member(), package);
            ben.keys.join(core, &commit.unwrap(), &all)
        };
        join("acme/one").unwrap();
        join("acme/two").unwrap();

        // After three months it is time for another. Whoever has the old one
        // can still add Ben with it, until it runs out.
        let is_now = |age: Duration| {
            let file = package_file(LAST_RESORT, &first.set);
            let file = std::fs::File::options()
                .write(true)
                .open(ben.dir.path().join(file));
            let time = std::time::SystemTime::now() - age - CLOCK_SKEW;
            file.unwrap().set_modified(time).unwrap();
        };
        is_now(CURRENT);
        assert!(!ben.keys.is_current(&first.set).unwrap());
        let second = ben.keys.key_packages().unwrap();
        assert!(ben.keys.is_current(&second.set).unwrap());
        join("acme/three").unwrap();

        let files = || std::fs::read_dir(ben.dir.path()).unwrap().count();
        let before = files();
        is_now(LIFETIME);
        ben.keys.key_packages().unwrap();
        refused(join("acme/four"), "no key package of this device");
        // One new set for one last resort.
        assert_eq!(files(), before + ONE_TIME);
    }

    #[test]
    fn a_directory_is_for_one_name_and_key() {
        let (emily, ben) = two();
        let dan = device("dan");
        let package = package(&ben, LIFETIME);
        let place = |device: &Device| device.dir.path().to_owned();
        let key = |seed| MemberKey::Ed25519(SigningKey::from_seed(&[seed; 32]).unwrap());
        let other = OpenMls::open(&place(&emily), "emily", key(9)).unwrap();
        let remove = other.remove_member(CORE, 1, &ben.keys.member());
        assert!(matches!(remove, Err(Error::Storage(_))));
        assert!(matches!(other.members(CORE), Err(Error::Storage(_))));
        // The keys it has are still there to read with.
        assert!(other.core_key(CORE, 1).is_ok());

        // A key package made before the change does not let the new one in.
        dan.keys.create(CORE).unwrap();
        let commit = dan.keys.add_member(CORE, 0, &ben.keys.member(), &package);
        let commit = commit.unwrap();
        ben.keys.forget(CORE).unwrap();
        let other = OpenMls::open(&place(&ben), "ben", key(9)).unwrap();
        let joined = other.join(CORE, &commit, &all);
        assert!(matches!(joined, Err(Error::Storage(_))));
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
