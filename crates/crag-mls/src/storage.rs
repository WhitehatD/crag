//! What OpenMLS keeps for one group, or for one key package.
//!
//! OpenMLS reads and writes its state in a dozen pieces, several to a change.
//! They are held in memory here and written to disk together by the caller,
//! in one file, once the change is whole: a crash leaves the state before the
//! change or the one after it, never half of it.

use openmls_traits::storage::{traits, StorageProvider, CURRENT_VERSION};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use zeroize::Zeroizing;

/// The state's pieces by name: a letter for the kind, then the key OpenMLS
/// gave.
#[derive(Default)]
pub(crate) struct Store(Mutex<Pieces>);

type Pieces = BTreeMap<Vec<u8>, Zeroizing<Vec<u8>>>;

/// OpenMLS's state could not be written down, or what was read is not it.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct StoreError(pub String);

impl From<StoreError> for crate::Error {
    fn from(error: StoreError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error).into()
    }
}

impl From<postcard::Error> for StoreError {
    fn from(error: postcard::Error) -> Self {
        StoreError(error.to_string())
    }
}

/// Postcard: the values one after another, without names or types. With them,
/// in MessagePack, the program was 1.4 MB larger. The price is that a value
/// OpenMLS adds or moves is not noticed by itself; a test reads an old file.
pub(crate) fn pack<T: Serialize + ?Sized>(value: &T) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    Ok(Zeroizing::new(postcard::to_allocvec(value)?))
}

/// What does not fill the bytes exactly was not written as a `T`.
pub(crate) fn unpack<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, StoreError> {
    match postcard::take_from_bytes(bytes)? {
        (value, []) => Ok(value),
        _ => Err(StoreError("longer than what it should hold".into())),
    }
}

impl Serialize for Store {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.collect_map(self.pieces().iter().map(|(name, piece)| (name, &**piece)))
    }
}

impl<'de> Deserialize<'de> for Store {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let pieces = BTreeMap::<Vec<u8>, Vec<u8>>::deserialize(from)?;
        let pieces = pieces.into_iter().map(|(k, v)| (k, Zeroizing::new(v)));
        Ok(Store(Mutex::new(pieces.collect())))
    }
}

impl Store {
    /// A panic inside a change ends it before it is saved, so what another
    /// holder of the lock left behind is never kept.
    fn pieces(&self) -> MutexGuard<'_, Pieces> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn put(
        &self,
        kind: u8,
        key: &impl Serialize,
        value: &(impl Serialize + ?Sized),
    ) -> Result<(), StoreError> {
        self.pieces().insert(name(kind, key)?, pack(value)?);
        Ok(())
    }

    fn get<T: for<'a> Deserialize<'a>>(
        &self,
        kind: u8,
        key: &impl Serialize,
    ) -> Result<Option<T>, StoreError> {
        let name = name(kind, key)?;
        self.pieces()
            .get(&name)
            .map(|bytes| unpack(bytes))
            .transpose()
    }

    fn remove(&self, kind: u8, key: &impl Serialize) -> Result<(), StoreError> {
        self.pieces().remove(&name(kind, key)?);
        Ok(())
    }
}

fn name(kind: u8, key: &impl Serialize) -> Result<Vec<u8>, StoreError> {
    let mut name = vec![kind];
    name.extend_from_slice(&pack(key)?);
    Ok(name)
}

/// The kinds that are not in the list below: the current epoch's HPKE keys,
/// whose name has three parts, and the group's settings.
const EPOCH_KEYS: u8 = b'h';
const SETTINGS: u8 = b'a';

/// The three methods of each piece that has one key and one value. `K` and
/// `V` come in the order the trait has them, which is not always the same.
macro_rules! pieces {
    ($($kind:literal:
        $write:ident<$($w:ident: $wt:ident),*>,
        $read:ident<$($r:ident: $rt:ident),*>,
        $delete:ident<$dt:ident>;
    )*) => {$(
        fn $write<$($w: traits::$wt<CURRENT_VERSION>),*>(
            &self,
            key: &K,
            value: &V,
        ) -> Result<(), StoreError> {
            self.put($kind, key, value)
        }

        fn $read<$($r: traits::$rt<CURRENT_VERSION>),*>(
            &self,
            key: &K,
        ) -> Result<Option<V>, StoreError> {
            self.get($kind, key)
        }

        fn $delete<K: traits::$dt<CURRENT_VERSION>>(&self, key: &K) -> Result<(), StoreError> {
            self.remove($kind, key)
        }
    )*};
}

#[rustfmt::skip]
impl StorageProvider<CURRENT_VERSION> for Store {
    type Error = StoreError;

    pieces! {
        b'b': write_tree<K: GroupId, V: TreeSync>,
            tree<K: GroupId, V: TreeSync>,
            delete_tree<GroupId>;
        b'c': write_interim_transcript_hash<K: GroupId, V: InterimTranscriptHash>,
            interim_transcript_hash<K: GroupId, V: InterimTranscriptHash>,
            delete_interim_transcript_hash<GroupId>;
        b'd': write_context<K: GroupId, V: GroupContext>,
            group_context<K: GroupId, V: GroupContext>,
            delete_context<GroupId>;
        b'e': write_confirmation_tag<K: GroupId, V: ConfirmationTag>,
            confirmation_tag<K: GroupId, V: ConfirmationTag>,
            delete_confirmation_tag<GroupId>;
        b'f': write_group_state<V: GroupState, K: GroupId>,
            group_state<V: GroupState, K: GroupId>,
            delete_group_state<GroupId>;
        b'g': write_message_secrets<K: GroupId, V: MessageSecrets>,
            message_secrets<K: GroupId, V: MessageSecrets>,
            delete_message_secrets<GroupId>;
        b'i': write_resumption_psk_store<K: GroupId, V: ResumptionPskStore>,
            resumption_psk_store<K: GroupId, V: ResumptionPskStore>,
            delete_all_resumption_psk_secrets<GroupId>;
        b'j': write_own_leaf_index<K: GroupId, V: LeafNodeIndex>,
            own_leaf_index<K: GroupId, V: LeafNodeIndex>,
            delete_own_leaf_index<GroupId>;
        b'k': write_group_epoch_secrets<K: GroupId, V: GroupEpochSecrets>,
            group_epoch_secrets<K: GroupId, V: GroupEpochSecrets>,
            delete_group_epoch_secrets<GroupId>;
        b'l': write_key_package<K: HashReference, V: KeyPackage>,
            key_package<K: HashReference, V: KeyPackage>,
            delete_key_package<HashReference>;
        b'm': write_encryption_key_pair<K: EncryptionKey, V: HpkeKeyPair>,
            encryption_key_pair<V: HpkeKeyPair, K: EncryptionKey>,
            delete_encryption_key_pair<EncryptionKey>;
        // Nothing below is used: members bring their own signature keys, and
        // crag's groups have no pre-shared keys.
        b'n': write_signature_key_pair<K: SignaturePublicKey, V: SignatureKeyPair>,
            signature_key_pair<K: SignaturePublicKey, V: SignatureKeyPair>,
            delete_signature_key_pair<SignaturePublicKey>;
        b'o': write_psk<K: PskId, V: PskBundle>,
            psk<V: PskBundle, K: PskId>,
            delete_psk<PskId>;
    }

    // OpenMLS reads its settings only from a format that says what each value
    // is, for the sake of an older way it wrote them. This one piece is JSON.

    fn write_mls_join_config<
        G: traits::GroupId<CURRENT_VERSION>,
        V: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(&self, group: &G, settings: &V) -> Result<(), StoreError> {
        let json = serde_json::to_string(settings).map_err(|e| StoreError(e.to_string()))?;
        self.put(SETTINGS, group, &json)
    }

    fn mls_group_join_config<
        G: traits::GroupId<CURRENT_VERSION>,
        V: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(&self, group: &G) -> Result<Option<V>, StoreError> {
        let json = self.get::<String>(SETTINGS, group)?;
        let settings = json.map(|json| serde_json::from_str(&json)).transpose();
        settings.map_err(|e| StoreError(e.to_string()))
    }

    fn delete_group_config<G: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group: &G,
    ) -> Result<(), StoreError> {
        self.remove(SETTINGS, group)
    }

    fn write_encryption_epoch_key_pairs<
        G: traits::GroupId<CURRENT_VERSION>,
        E: traits::EpochKey<CURRENT_VERSION>,
        V: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(&self, group: &G, epoch: &E, leaf: u32, pairs: &[V]) -> Result<(), StoreError> {
        self.put(EPOCH_KEYS, &(group, epoch, leaf), pairs)
    }

    fn encryption_epoch_key_pairs<
        G: traits::GroupId<CURRENT_VERSION>,
        E: traits::EpochKey<CURRENT_VERSION>,
        V: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(&self, group: &G, epoch: &E, leaf: u32) -> Result<Vec<V>, StoreError> {
        Ok(self.get(EPOCH_KEYS, &(group, epoch, leaf))?.unwrap_or_default())
    }

    fn delete_encryption_epoch_key_pairs<
        G: traits::GroupId<CURRENT_VERSION>,
        E: traits::EpochKey<CURRENT_VERSION>,
    >(&self, group: &G, epoch: &E, leaf: u32) -> Result<(), StoreError> {
        self.remove(EPOCH_KEYS, &(group, epoch, leaf))
    }

    // Proposals that wait for someone else to commit them. A crag commit
    // carries its own proposals and refers to none, so there are never any.

    fn queue_proposal<
        G: traits::GroupId<CURRENT_VERSION>,
        R: traits::ProposalRef<CURRENT_VERSION>,
        P: traits::QueuedProposal<CURRENT_VERSION>,
    >(&self, _: &G, _: &R, _: &P) -> Result<(), StoreError> {
        Err(StoreError("proposals are not kept".into()))
    }

    fn append_own_leaf_node<
        G: traits::GroupId<CURRENT_VERSION>,
        L: traits::LeafNode<CURRENT_VERSION>,
    >(&self, _: &G, _: &L) -> Result<(), StoreError> {
        Err(StoreError("proposals are not kept".into()))
    }

    fn own_leaf_nodes<
        G: traits::GroupId<CURRENT_VERSION>,
        L: traits::LeafNode<CURRENT_VERSION>,
    >(&self, _: &G) -> Result<Vec<L>, StoreError> {
        Ok(Vec::new())
    }

    fn queued_proposal_refs<
        G: traits::GroupId<CURRENT_VERSION>,
        R: traits::ProposalRef<CURRENT_VERSION>,
    >(&self, _: &G) -> Result<Vec<R>, StoreError> {
        Ok(Vec::new())
    }

    fn queued_proposals<
        G: traits::GroupId<CURRENT_VERSION>,
        R: traits::ProposalRef<CURRENT_VERSION>,
        P: traits::QueuedProposal<CURRENT_VERSION>,
    >(&self, _: &G) -> Result<Vec<(R, P)>, StoreError> {
        Ok(Vec::new())
    }

    fn remove_proposal<
        G: traits::GroupId<CURRENT_VERSION>,
        R: traits::ProposalRef<CURRENT_VERSION>,
    >(&self, _: &G, _: &R) -> Result<(), StoreError> {
        Ok(())
    }

    fn delete_own_leaf_nodes<G: traits::GroupId<CURRENT_VERSION>>(
        &self,
        _: &G,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    fn clear_proposal_queue<
        G: traits::GroupId<CURRENT_VERSION>,
        R: traits::ProposalRef<CURRENT_VERSION>,
    >(&self, _: &G) -> Result<(), StoreError> {
        Ok(())
    }
}
