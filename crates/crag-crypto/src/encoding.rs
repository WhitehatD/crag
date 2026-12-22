//! Lower-case hex, base64 and URL-safe base64.
//!
//! Decoding takes the canonical form only, so a value has one spelling: no
//! upper-case hex, no missing or extra padding, no stray bits at the end.
//! None of it runs in constant time; secrets are stored as bytes.

use crate::Error;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;

const DIGITS: &[u8; 16] = b"0123456789abcdef";

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 15)] as char);
    }
    out
}

pub fn unhex(text: &str) -> Result<Vec<u8>, Error> {
    let err = Error::Encoding("lower-case hex");
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(err),
    };
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return Err(err);
    };
    pairs
        .iter()
        .map(|[high, low]| Ok(nibble(*high)? << 4 | nibble(*low)?))
        .collect()
}

/// Standard base64 with padding: signed notes, SSH, PEM.
pub fn base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn unbase64(text: &str) -> Result<Vec<u8>, Error> {
    STANDARD
        .decode(text)
        .map_err(|_| Error::Encoding("base64 with padding"))
}

/// URL-safe base64 without padding: JWTs, JWKs, WebAuthn.
pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unbase64url(text: &str) -> Result<Vec<u8>, Error> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Error::Encoding("URL-safe base64 without padding"))
}

/// Bytes in what serde writes, for `#[serde(with = "encoding::bytes")]`: as
/// URL-safe base64 in JSON, where a list of numbers takes three times the
/// room, and as they are in a format that people do not read. The field is a
/// `Vec<u8>` or an array.
///
/// [`bytes::option`] is for one that may be absent, [`bytes::list`] for many.
#[cfg(feature = "serde")]
pub mod bytes {
    use super::{base64url, unbase64url};
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: impl AsRef<[u8]>, out: S) -> Result<S::Ok, S::Error> {
        match out.is_human_readable() {
            true => out.serialize_str(&base64url(bytes.as_ref())),
            false => out.serialize_bytes(bytes.as_ref()),
        }
    }

    pub fn deserialize<'de, D, B>(from: D) -> Result<B, D::Error>
    where
        D: Deserializer<'de>,
        B: TryFrom<Vec<u8>>,
    {
        let bytes = match from.is_human_readable() {
            true => unbase64url(&String::deserialize(from)?).map_err(D::Error::custom)?,
            false => Vec::deserialize(from)?,
        };
        let wrong = |_| D::Error::custom("the wrong number of bytes");
        bytes.try_into().map_err(wrong)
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
    fn values_survive_the_round_trip() {
        let all: Vec<u8> = (0..=255).collect();
        for n in [0, 1, 2, 3, 255, 256] {
            let bytes = &all[..n];
            assert_eq!(unhex(&hex(bytes)).unwrap(), bytes);
            assert_eq!(unbase64(&base64(bytes)).unwrap(), bytes);
            assert_eq!(unbase64url(&base64url(bytes)).unwrap(), bytes);
        }
        assert_eq!(hex(&[0x0f, 0xa0]), "0fa0");
        assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn bytes_are_base64_in_json() {
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        struct All {
            #[serde(with = "bytes")]
            any: Vec<u8>,
            #[serde(with = "bytes")]
            four: [u8; 4],
            #[serde(with = "bytes::option")]
            none: Option<Vec<u8>>,
            #[serde(with = "bytes::option")]
            some: Option<Vec<u8>>,
            #[serde(with = "bytes::list")]
            list: Vec<Vec<u8>>,
        }
        let all = All {
            any: vec![0xfb, 0xff],
            four: [0; 4],
            none: None,
            some: Some(vec![]),
            list: vec![vec![1], vec![2]],
        };
        let json = r#"{"any":"-_8","four":"AAAAAA","none":null,"some":"","list":["AQ","Ag"]}"#;
        assert_eq!(serde_json::to_string(&all).unwrap(), json);
        assert_eq!(serde_json::from_str::<All>(json).unwrap(), all);
        for (good, bad) in [("AAAAAA", "AAAA"), ("-_8", "+/8="), ("AQ", "AR")] {
            let json = json.replace(good, bad);
            assert!(serde_json::from_str::<All>(&json).is_err(), "{json}");
        }
    }

    #[test]
    fn a_value_has_one_spelling() {
        for bad in ["0", "0G", "0A", "é", "0x", " 00"] {
            assert!(unhex(bad).is_err(), "{bad}");
        }
        for bad in ["+/8", "+/9=", "-_8=", "+/8=\n", "+/8=="] {
            assert!(unbase64(bad).is_err(), "{bad}");
        }
        for bad in ["-_8=", "-_9", "+/8", "-_8\n"] {
            assert!(unbase64url(bad).is_err(), "{bad}");
        }
    }
}
