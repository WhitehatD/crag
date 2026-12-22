//! What devices and the server send each other. All of it is for serde: in JSON
//! bytes are base64.

use crate::Member;
use serde::{Deserialize, Serialize};

/// A change of members, as whoever makes it asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Add(Member),
    Remove(Member),
}

impl Op {
    /// Whom it adds or removes.
    pub fn member(&self) -> &Member {
        match self {
            Op::Add(member) | Op::Remove(member) => member,
        }
    }

    pub(crate) fn added(&self) -> &[Member] {
        match self {
            Op::Add(member) => std::slice::from_ref(member),
            Op::Remove(_) => &[],
        }
    }

    pub(crate) fn removed(&self) -> &[Member] {
        match self {
            Op::Add(_) => &[],
            Op::Remove(member) => std::slice::from_ref(member),
        }
    }
}

/// A change of members, made. The server keeps one for each epoch of a core.
///
/// The change itself is encrypted, so the server is told what it does. Every
/// member checks that this is what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// The epoch the commit starts: the one it was made in, plus one.
    pub epoch: u64,
    pub op: Op,
    /// The MLS message, for every member.
    #[serde(with = "bytes")]
    pub commit: Vec<u8>,
    /// For the member added, if one is. The server hands it to nobody else,
    /// and to nobody before it has taken the commit.
    #[serde(with = "bytes::option")]
    pub welcome: Option<Vec<u8>>,
    /// For every member and the one added: the keys of all earlier epochs,
    /// sealed under this one's. 28 bytes, and 32 for each earlier epoch. They
    /// open only next to the `op` they were sealed with.
    #[serde(with = "bytes")]
    pub history: Vec<u8>,
    /// 32 bytes derived from the epoch's key, by which a device sees that the
    /// server's epoch of this number is the one it is in. They say nothing
    /// about the key.
    #[serde(with = "bytes")]
    pub fingerprint: Vec<u8>,
}

/// What a member leaves with the server so that others can add it to a core
/// while it is offline. A new set takes the place of the one before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPackages {
    /// Each for one addition. The server hands each out once.
    #[serde(with = "bytes::list")]
    pub one_time: Vec<Vec<u8>>,
    /// For when the others are gone, and then for as often as it takes (RFC
    /// 9420, section 16.8). Otherwise whoever used them up would keep this
    /// member out.
    #[serde(with = "bytes")]
    pub last_resort: Vec<u8>,
    /// Names this set.
    #[serde(with = "bytes")]
    pub set: Vec<u8>,
}

/// What a core's server has for a device that says at which epoch it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct News {
    /// The core's current epoch, or nothing if the device is not a member of
    /// it: not yet, or no longer.
    pub epoch: Option<u64>,
    /// The [`Commit::fingerprint`] of the epoch the device is at, if the
    /// server has one and has not removed the device before.
    #[serde(with = "bytes::option")]
    pub fingerprint: Option<Vec<u8>>,
    /// The commits after the device's epoch, or the first of them. If the
    /// device was added and has not joined yet, the first is the one that
    /// added it, with its welcome; no other has one.
    pub commits: Vec<Commit>,
    /// How many of the device's one-time key packages are left.
    pub one_time_left: u64,
    /// The [`KeyPackages::set`] they are from. Empty if there never was one.
    #[serde(with = "bytes")]
    pub set: Vec<u8>,
}

/// The server's answer to a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Posted {
    /// It has this commit, from now or from before.
    Accepted,
    /// The core is not at the epoch the commit was made in any more: another
    /// commit came first. Catch up and make the change again.
    Stale { current: u64 },
    /// It does not have this commit and will not take it.
    Refused { why: String },
}

/// Bytes, as base64 in JSON, where a list of numbers takes three times the
/// room, and as they are in a device's files.
pub(crate) mod bytes {
    use crag_crypto::encoding::{base64, unbase64};
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], out: S) -> Result<S::Ok, S::Error> {
        match out.is_human_readable() {
            true => out.serialize_str(&base64(bytes)),
            false => out.serialize_bytes(bytes),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        match from.is_human_readable() {
            true => unbase64(&String::deserialize(from)?).map_err(D::Error::custom),
            false => Vec::deserialize(from),
        }
    }

    #[derive(Serialize)]
    struct Ref<'a>(#[serde(with = "self")] &'a [u8]);

    #[derive(Deserialize)]
    struct Owned(#[serde(with = "self")] Vec<u8>);

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            value: &Option<Vec<u8>>,
            out: S,
        ) -> Result<S::Ok, S::Error> {
            value.as_deref().map(Ref).serialize(out)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            from: D,
        ) -> Result<Option<Vec<u8>>, D::Error> {
            Ok(Option::<Owned>::deserialize(from)?.map(|owned| owned.0))
        }
    }

    pub mod list {
        use super::*;

        pub fn serialize<S: Serializer>(value: &[Vec<u8>], out: S) -> Result<S::Ok, S::Error> {
            out.collect_seq(value.iter().map(|bytes| Ref(bytes)))
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Vec<u8>>, D::Error> {
            let list = Vec::<Owned>::deserialize(from)?;
            Ok(list.into_iter().map(|owned| owned.0).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_base64_in_json_and_as_they_are_on_disk() {
        let member = Member {
            name: "emily".into(),
            key: vec![1, 2, 3],
        };
        let commit = Commit {
            epoch: 7,
            op: Op::Add(member),
            commit: vec![255; 3],
            welcome: Some(vec![0]),
            history: vec![],
            fingerprint: vec![4; 2],
        };
        let json = serde_json::to_string(&commit).unwrap();
        let expected = r#"{"epoch":7,"op":{"add":{"name":"emily","key":"AQID"}},"commit":"////","welcome":"AA==","history":"","fingerprint":"BAQ="}"#;
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<Commit>(&json).unwrap(), commit);
        let packed = crate::storage::pack(&commit).unwrap();
        assert_eq!(
            packed[..],
            *b"\x07\0\x05emily\x03\x01\x02\x03\x03\xff\xff\xff\x01\x01\0\0\x02\x04\x04"
        );
        assert_eq!(crate::storage::unpack::<Commit>(&packed).unwrap(), commit);

        let packages = KeyPackages {
            one_time: vec![vec![1], vec![2]],
            last_resort: vec![3],
            set: vec![],
        };
        let json = serde_json::to_string(&packages).unwrap();
        assert_eq!(
            json,
            r#"{"one_time":["AQ==","Ag=="],"last_resort":"Aw==","set":""}"#
        );
        assert_eq!(
            serde_json::from_str::<KeyPackages>(&json).unwrap(),
            packages
        );
        assert!(serde_json::from_str::<KeyPackages>(&json.replace("Aw==", "Aw")).is_err());
    }
}
