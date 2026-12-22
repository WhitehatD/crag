//! What is signed, hashed, authenticated or derived, and for what purpose.

/// One purpose crag signs, hashes, seals or derives for.
///
/// Declared once as a constant, by the crate that owns the purpose. The name
/// carries that crate and a version, so a changed format gets a new name and
/// two crates never share one:
///
/// ```
/// use crag_crypto::Domain;
/// const ENTRY: Domain = Domain::new("crag-record/entry/v1");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Domain(&'static str);

/// Starts every message that names a crag purpose. The NUL keeps it out of
/// every text format crag also signs: a JWT, a signed note, an AWS request.
const PREFIX: &[u8] = b"crag\0";

impl Domain {
    /// Names a purpose. Panics, at compile time when the domain is a
    /// constant, unless the name is 1 to 255 printable ASCII characters
    /// without spaces.
    pub const fn new(name: &'static str) -> Domain {
        let bytes = name.as_bytes();
        assert!(
            !bytes.is_empty() && bytes.len() <= 255,
            "a domain's name is 1 to 255 characters"
        );
        let mut i = 0;
        while i < bytes.len() {
            assert!(
                bytes[i].is_ascii_graphic(),
                "a domain's name is printable ASCII without spaces"
            );
            i += 1;
        }
        Domain(name)
    }

    /// The message made of `parts`, for this purpose. Each part goes in with
    /// its length, so `["ab", "c"]` and `["a", "bc"]` are different messages.
    pub const fn over<'a>(self, parts: &'a [&'a [u8]]) -> Message<'a> {
        Message(Kind::Named(self, parts))
    }
}

/// The input of a signature, hash, MAC or key derivation.
#[derive(Clone, Copy)]
pub struct Message<'a>(Kind<'a>);

#[derive(Clone, Copy)]
enum Kind<'a> {
    Named(Domain, &'a [&'a [u8]]),
    External(&'a [u8]),
}

impl<'a> Message<'a> {
    /// Bytes whose format is defined elsewhere and names its own purpose: a
    /// JWT's signing input, a signed note, a Merkle tree node, an AWS
    /// request. They are used exactly as they are.
    pub const fn external(bytes: &'a [u8]) -> Message<'a> {
        Message(Kind::External(bytes))
    }

    /// The exact bytes that are signed or hashed, for a signer outside this
    /// crate: a hardware key, a cloud KMS.
    ///
    /// A named message is `"crag"`, a zero byte, the length of the name in one
    /// byte, the name, then each part after its length in 8 big-endian bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.each(|piece| out.extend_from_slice(piece));
        out
    }

    /// Calls `f` with the pieces of [`Message::to_bytes`], in order.
    pub(crate) fn each(&self, mut f: impl FnMut(&[u8])) {
        match self.0 {
            Kind::External(bytes) => f(bytes),
            Kind::Named(Domain(name), parts) => {
                f(PREFIX);
                f(&[name.len() as u8]);
                f(name.as_bytes());
                for part in parts {
                    f(&(part.len() as u64).to_be_bytes());
                    f(part);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Domain = Domain::new("crag-crypto/test-a/v1");

    #[test]
    fn a_named_message_has_a_fixed_layout() {
        let d = Domain::new("ab");
        assert_eq!(
            d.over(&[b"xyz", b""]).to_bytes(),
            b"crag\0\x02ab\0\0\0\0\0\0\0\x03xyz\0\0\0\0\0\0\0\0"
        );
        assert_eq!(d.over(&[]).to_bytes(), b"crag\0\x02ab");
        assert_eq!(Message::external(b"xyz").to_bytes(), b"xyz");
    }

    #[test]
    fn different_parts_and_names_are_different_messages() {
        let all = [
            A.over(&[b"ab", b"c"]).to_bytes(),
            A.over(&[b"a", b"bc"]).to_bytes(),
            A.over(&[b"abc"]).to_bytes(),
            A.over(&[b"abc", b""]).to_bytes(),
            A.over(&[]).to_bytes(),
            A.over(&[b""]).to_bytes(),
            Domain::new("crag-crypto/test-b/v1")
                .over(&[b"abc"])
                .to_bytes(),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    #[should_panic(expected = "1 to 255")]
    fn an_empty_name_is_refused() {
        Domain::new("");
    }

    #[test]
    #[should_panic(expected = "without spaces")]
    fn a_name_with_a_space_is_refused() {
        Domain::new("crag entry");
    }
}
