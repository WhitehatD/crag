//! What a copy of a core and its server say to each other, in one place for
//! both ends. Entries go as bytes, sealed ([`crag_record::seal`]), and everything
//! else as JSON, in which bytes are lower-case hex.
//!
//! Tokens are made by whoever will use them and only their SHA-256 is sent, once.
//! A call whose reply was lost can therefore be made again and means the same.

pub mod identity;
pub mod public_log;
pub mod team;

use anyhow::{bail, ensure, Context, Result};
use crag_crypto::Message;
use crag_record::seal::Envelope;
use crag_record::ENVELOPE_MAX;
use serde::{Deserialize, Serialize};

/// The most entries in one reply to a pull, or in one push.
pub const ENTRIES_MAX: usize = 1000;
/// A body of entries ends with the first one that takes it over this.
pub const ENTRIES_BYTES: usize = 4 << 20;
/// The most bytes in a push.
pub const PUSH_MAX: usize = ENTRIES_BYTES + ENVELOPE_MAX;
/// What a body of entries is, and not JSON.
pub const ENTRIES_TYPE: &str = "application/octet-stream";
/// The most bytes in a body of JSON.
pub const JSON_MAX: usize = 1 << 20;
/// The most ids in one request or reply.
pub const IDS_MAX: usize = 1000;
/// The most wrapped keys in one request: more than a body of JSON has room for,
/// when each is one.
const KEYS_MAX: usize = JSON_MAX / 128;

/// What stands for a token everywhere but with the one who made it.
pub fn token_hash(token: &str) -> [u8; 32] {
    crag_crypto::sha256(Message::external(token.as_bytes()))
}

/// The address of a server in the one spelling a proof is made for: no slash at
/// the end, and the scheme and the host in lower case.
pub fn address(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let host = url.find("://").map_or(0, |at| at + 3);
    let path = url[host..].find('/').map_or(url.len(), |at| host + at);
    let (start, path) = url.split_at(path);
    start.to_ascii_lowercase() + path
}

/// Bytes as lower-case hex.
pub mod as_hex {
    use crag_crypto::encoding::{hex, unhex};
    use serde::de::{Deserialize, Deserializer, Error};
    use serde::Serializer;

    pub fn serialize<S: Serializer>(bytes: impl AsRef<[u8]>, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&hex(bytes.as_ref()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: TryFrom<Vec<u8>>>(
        from: D,
    ) -> Result<T, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        let bytes = unhex(&text).map_err(D::Error::custom)?;
        let size = bytes.len();
        T::try_from(bytes)
            .map_err(|_| D::Error::custom(format!("{size} bytes are not what it holds")))
    }
}

/// A list that is given up at the first item after `MOST`. A body full of empty
/// items would otherwise take many times its own size, and what a request takes
/// is counted by the size of its body.
fn at_most<'de, D, T, const MOST: usize>(from: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Items<T, const MOST: usize>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MOST: usize> serde::de::Visitor<'de> for Items<T, MOST> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a list of at most {MOST}")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut from: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = from.next_element()? {
                if items.len() == MOST {
                    let why = format!("a list has at most {MOST} items");
                    return Err(serde::de::Error::custom(why));
                }
                items.push(item);
            }
            Ok(items)
        }
    }

    from.deserialize_seq(Items::<T, MOST>(std::marker::PhantomData))
}

/// `POST /v2/cores`: puts a core on the server.
#[derive(Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    /// The server's address as its client knows it, which is in the proof.
    pub address: String,
    /// The header of the core's first entry.
    #[serde(with = "as_hex")]
    pub header: Vec<u8>,
    pub label: String,
    #[serde(with = "as_hex")]
    pub token_hash: [u8; 32],
    #[serde(with = "as_hex")]
    pub proof: [u8; 64],
}

/// An epoch key wrapped for one member.
#[derive(Serialize, Deserialize)]
pub struct Wrapped {
    pub epoch: u32,
    #[serde(with = "as_hex")]
    pub key: Vec<u8>,
}

/// `POST /v2/members`: opens an invite, or lets in a member that only reads.
#[derive(Serialize, Deserialize)]
pub struct Invite {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub label: String,
    /// The token is the member's own from the start, and good for reading the core
    /// and nothing else.
    #[serde(default)]
    pub reads: bool,
    #[serde(with = "as_hex")]
    pub token_hash: [u8; 32],
    /// Every key of the core so far.
    #[serde(deserialize_with = "at_most::<_, _, KEYS_MAX>")]
    pub envelopes: Vec<Wrapped>,
    /// See [`Keys::others`].
    pub others: Option<Wrapped>,
}

#[derive(Serialize, Deserialize)]
pub struct Invited {
    /// `None` for a member that only reads: there is nothing to exchange.
    pub expires_at: Option<String>,
}

/// `POST /v2/join`: exchanges the token of an invite for one of the member's own.
#[derive(Serialize, Deserialize)]
pub struct Join {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(with = "as_hex")]
    pub token_hash: [u8; 32],
    #[serde(with = "as_hex")]
    pub key: [u8; 32],
    /// The server's address, as [`address`] writes it. The proof is for it.
    pub address: String,
    #[serde(with = "as_hex")]
    pub proof: [u8; 64],
    /// What an account service signed about whose machine this is, where there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// `POST /v2/writers`: registers a key the member seals with.
#[derive(Serialize, Deserialize)]
pub struct Register {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(with = "as_hex")]
    pub key: [u8; 32],
    /// The server's address, as [`address`] writes it. The proof is for it.
    pub address: String,
    #[serde(with = "as_hex")]
    pub proof: [u8; 64],
}

/// A key of the core for whoever has this label.
#[derive(Serialize, Deserialize)]
pub struct ForMember {
    pub label: String,
    pub epoch: u32,
    #[serde(with = "as_hex")]
    pub key: Vec<u8>,
}

/// `POST /v2/rotate`: passes the keys the core's team made on to whoever is not on it.
#[derive(Serialize, Deserialize)]
pub struct Rotate {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(deserialize_with = "at_most::<_, _, KEYS_MAX>")]
    pub envelopes: Vec<ForMember>,
    /// The labels of those who get none and have no seat in the core. They are out.
    #[serde(deserialize_with = "at_most::<_, _, KEYS_MAX>")]
    pub end: Vec<String>,
}

/// What `GET /v2/keys` gives a member.
#[derive(Serialize, Deserialize)]
pub struct Keys {
    pub label: String,
    /// The number of the key entries are sealed with now.
    pub epoch: u32,
    /// The keys that were wrapped for this member: all of them before it is on the
    /// team, and for an owner always.
    pub envelopes: Vec<Wrapped>,
    /// The keys whose number is another one's, all together, sealed under the key with the
    /// number here. There are some once a server was put back to an earlier day and two
    /// computers went on from there without each other.
    pub others: Option<Wrapped>,
    /// `None` while the core has no team.
    pub team: Option<team::Stand>,
}

/// The most bytes in [`Keys::others`].
pub const OTHERS_MAX: usize = 36 * KEYS_MAX + 28;

/// What came of it: the labels of everyone who is out.
#[derive(Serialize, Deserialize)]
pub struct Rotated {
    pub removed: Vec<String>,
}

/// The header in which a pull, a push and a request to drop words carry the [`Mark`] their
/// sender saw last, and their replies the newest one.
pub const MARK: &str = "crag-mark";

/// One change of a core on its server: which one it is (8 bytes, a later one is greater) and
/// 16 random bytes. A server that has it has everything from before it as well. One that was
/// put back to an earlier day does not have it, whatever has happened there since, and says
/// so with 410. Then whoever asked can rely on nothing they know of it.
pub type Mark = [u8; 24];

/// What came of `POST /v2/push`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Pushed {
    /// How many entries were not there yet.
    pub added: usize,
    /// The position of the core's last entry.
    pub last: i64,
    /// The ids of those that were kept without their words, because the server
    /// had been asked to drop them.
    pub forgotten: Vec<String>,
}

/// The id of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(#[serde(with = "as_hex")] pub [u8; 32]);

/// `POST /v2/forget`: drops the words of these entries.
#[derive(Serialize, Deserialize)]
pub struct Forget {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(deserialize_with = "at_most::<_, _, IDS_MAX>")]
    pub ids: Vec<EntryId>,
}

/// How many of them had any.
#[derive(Serialize, Deserialize)]
pub struct Dropped {
    pub dropped: usize,
}

/// What `GET /v2/forgotten` gives: entries whose words were dropped.
#[derive(Serialize, Deserialize)]
pub struct Forgotten {
    pub ids: Vec<String>,
}

/// `POST /v2/cores/delete`.
#[derive(Serialize, Deserialize)]
pub struct Delete {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
}

/// What `GET /v2/events` gives: the core's audit log, the oldest line first.
#[derive(Serialize, Deserialize)]
pub struct Events {
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub detail: Option<String>,
}

/// What `GET /v2/pull` gives:
///
/// ```text
/// last (8) ‖ more (1) ‖ count (2) ‖ count × sealer's public key (32)
/// ‖ for each entry: sealer's index (2) ‖ envelope
/// ```
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// The server's position after these entries.
    pub last: i64,
    /// Whether it has more after that.
    pub more: bool,
    /// Each with the public key of who sealed it.
    pub entries: Vec<([u8; 32], Envelope)>,
}

/// The most bytes in a page.
pub const PAGE_MAX: usize = 8 + 1 + 2 + ENTRIES_MAX * (32 + 2) + ENTRIES_BYTES + ENVELOPE_MAX;

impl Page {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut sealers: Vec<[u8; 32]> = Vec::new();
        let mut body = Vec::new();
        for (sealer, envelope) in &self.entries {
            let at = sealers.iter().position(|key| key == sealer);
            let at = at.unwrap_or_else(|| {
                sealers.push(*sealer);
                sealers.len() - 1
            });
            body.extend(u16::try_from(at).expect("a page is short").to_be_bytes());
            body.extend(envelope.to_bytes());
        }
        let mut out = Vec::with_capacity(11 + sealers.len() * 32 + body.len());
        out.extend(self.last.to_be_bytes());
        out.push(u8::from(self.more));
        let count = u16::try_from(sealers.len()).expect("a page is short");
        out.extend(count.to_be_bytes());
        out.extend(sealers.as_flattened());
        out.append(&mut body);
        out
    }

    pub fn read(bytes: &[u8]) -> Result<Page> {
        let short = "the page is cut short";
        let (last, rest) = bytes.split_first_chunk().context(short)?;
        let (&[more], rest) = rest.split_first_chunk().context(short)?;
        let (count, rest) = rest.split_first_chunk().context(short)?;
        let count = usize::from(u16::from_be_bytes(*count));
        let (sealers, mut rest) = rest.split_at_checked(count * 32).context(short)?;
        let (sealers, _) = sealers.as_chunks::<32>();
        let mut page = Page {
            last: i64::from_be_bytes(*last),
            more: match more {
                0 => false,
                1 => true,
                _ => bail!("the page is malformed"),
            },
            entries: Vec::new(),
        };
        while !rest.is_empty() {
            let (at, envelope) = rest.split_first_chunk().context(short)?;
            let sealer = sealers.get(usize::from(u16::from_be_bytes(*at)));
            let sealer = *sealer.context("the page names a sealer it does not have")?;
            let (envelope, after) = Envelope::read(envelope)?;
            page.entries.push((sealer, envelope));
            rest = after;
        }
        Ok(page)
    }
}

/// The envelopes in a push, one after another.
pub fn read_envelopes(mut bytes: &[u8]) -> Result<Vec<Envelope>> {
    let mut found = Vec::new();
    while !bytes.is_empty() {
        ensure!(
            found.len() < ENTRIES_MAX,
            "at most {ENTRIES_MAX} entries a push"
        );
        let (envelope, rest) = Envelope::read(bytes)?;
        found.push(envelope);
        bytes = rest;
    }
    Ok(found)
}

/// 32 random bytes in hex: a token.
pub fn new_token() -> anyhow::Result<String> {
    use anyhow::Context;
    let bytes = crag_crypto::random::<32>().context("no randomness for a token")?;
    Ok(crag_crypto::encoding::hex(bytes.expose()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_record::seal::Form;
    use crag_record::Id;

    fn envelope(of: u8, payload: usize) -> Envelope {
        Envelope {
            form: Form::Whole,
            epoch: 3,
            id: Id([of; 32]),
            signature: [of; 64],
            sealer_signature: [7; 64],
            header: vec![of; 177],
            payload_len: payload as u32,
            payload: vec![of; payload],
        }
    }

    #[test]
    fn a_page_comes_back_as_it_was_and_names_each_sealer_once() {
        let mut dropped = envelope(3, 50);
        dropped.drop_payload();
        let page = Page {
            last: 41,
            more: true,
            entries: vec![
                ([1; 32], envelope(1, 100)),
                ([2; 32], envelope(2, 0)),
                ([1; 32], dropped),
            ],
        };
        let bytes = page.to_bytes();
        let sealed: usize = page.entries.iter().map(|(_, e)| e.to_bytes().len()).sum();
        assert_eq!(bytes.len(), 11 + 2 * 32 + 3 * 2 + sealed);
        assert_eq!(Page::read(&bytes).unwrap(), page);
        let empty = Page::default().to_bytes();
        assert_eq!(
            (empty.len(), Page::read(&empty).unwrap()),
            (11, Page::default())
        );

        // Cut anywhere but between two entries it is no page.
        let whole: Vec<usize> = (0..bytes.len())
            .filter(|&at| Page::read(&bytes[..at]).is_ok())
            .collect();
        let first = 11 + 64;
        let second = first + 2 + page.entries[0].1.to_bytes().len();
        let third = second + 2 + page.entries[1].1.to_bytes().len();
        assert_eq!(whole, [first, second, third]);
        let mut other = bytes.clone();
        other[8] = 2;
        assert!(Page::read(&other).is_err());
        other[8] = 1;
        other[first + 1] = 2;
        assert!(Page::read(&other).is_err(), "there is no third sealer");
    }

    #[test]
    fn a_push_holds_so_many_entries_and_no_more() {
        let one = envelope(1, 0).to_bytes();
        let read = |n: usize| read_envelopes(&one.repeat(n)).map(|found| found.len());
        assert_eq!(read(0).unwrap(), 0);
        assert_eq!(read(ENTRIES_MAX).unwrap(), ENTRIES_MAX);
        assert!(read(ENTRIES_MAX + 1).is_err());
        assert!(read_envelopes(&one[1..]).is_err());
    }

    /// Whatever is in it, what a body is read into takes no more than the body and
    /// what the lists in it are allowed.
    #[test]
    fn a_list_is_given_up_when_it_is_too_long() {
        let core = "ab".repeat(32);
        let forget = |id: &str, n: usize| {
            let ids = vec![format!("\"{id}\""); n].join(",");
            let body = format!("{{\"core\":\"{core}\",\"ids\":[{ids}]}}");
            serde_json::from_str::<Forget>(&body).map(|forget| forget.ids.len())
        };
        assert_eq!(forget(&core, 0).unwrap(), 0);
        assert_eq!(forget(&core, IDS_MAX).unwrap(), IDS_MAX);
        let why = |done: serde_json::Result<usize>| done.unwrap_err().to_string();
        let long = why(forget(&core, IDS_MAX + 1));
        assert!(long.contains("at most 1000 items"), "{long}");
        // An id that is none ends it at the first.
        let empty = why(forget("", 300_000));
        assert!(empty.contains("0 bytes are not what it holds"), "{empty}");
        assert!(
            empty.ends_with(&format!("column {}", core.len() + 21)),
            "{empty}"
        );

        // Every key there is room for passes, and no more of them than that.
        let rotate = |label: &str, key: &str, n: usize| {
            let one = format!("{{\"label\":\"{label}\",\"epoch\":1,\"key\":\"{key}\"}}");
            let all = vec![one; n].join(",");
            let body = format!("{{\"core\":\"{core}\",\"envelopes\":[{all}],\"end\":[]}}");
            let read = serde_json::from_str::<Rotate>(&body);
            (body.len(), read.map(|rotate| rotate.envelopes.len()))
        };
        let key = "cd".repeat(60);
        let (size, read) = rotate("", &key, KEYS_MAX);
        assert!(size > JSON_MAX);
        assert_eq!(read.unwrap(), KEYS_MAX);
        let (size, read) = rotate("", "", KEYS_MAX + 1);
        assert!(size < JSON_MAX && read.is_err());
    }

    #[test]
    fn an_address_has_one_spelling() {
        for (url, is) in [
            ("https://Cores.Example/", "https://cores.example"),
            (" HTTP://127.0.0.1:8790 ", "http://127.0.0.1:8790"),
            ("https://a.example/Crag/x/", "https://a.example/Crag/x"),
            ("a.example/Crag", "a.example/Crag"),
        ] {
            assert_eq!(address(url), is);
            assert_eq!(address(is), is);
        }
    }

    #[test]
    fn bytes_are_hex_of_the_length_they_have() {
        let register = Register {
            core: [0xab; 32],
            key: [1; 32],
            address: "https://crag.example".into(),
            proof: [2; 64],
        };
        let text = serde_json::to_string(&register).unwrap();
        assert!(text.starts_with(&format!("{{\"core\":\"{}\"", "ab".repeat(32))));
        let back: Register = serde_json::from_str(&text).unwrap();
        assert_eq!((back.core, back.proof), (register.core, register.proof));
        for bad in [text.replace("abab", "ab"), text.replace("abab", "ABab")] {
            assert!(serde_json::from_str::<Register>(&bad).is_err(), "{bad}");
        }
    }
}
