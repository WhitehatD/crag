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
