//! What an agent gives to an agent it starts: a Biscuit, which it narrows
//! itself, without asking a server.
//!
//! The format is <https://github.com/eclipse-biscuit/biscuit/blob/main/SPECIFICATIONS.md>.
//! A server reads one with the `biscuit-auth` crate. That crate is a whole
//! Datalog engine, and a device only adds a block, so the little of the format
//! that takes is written out here. The tests check it against the crate.

use crate::{Action, ChainLink, Kind, PrincipalChain};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::bytes;
use crag_crypto::Message;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

/// Why a pass cannot be narrowed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the pass cannot be narrowed: {0}")]
pub struct PassError(pub String);

/// Says what its holder may do in one core and until when, with the chain it
/// was made for. A server makes the first one from a grant. Each holder can
/// [`narrow`](Self::narrow) it for a sub-agent, which can do the same again.
///
/// Whoever has it can use it, as often as they like until it ends. So it has no
/// `Debug`. Narrow it before you hand it on, and hand it on as you would a
/// password.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    #[serde(with = "bytes")]
    pub(crate) token: Vec<u8>,
    /// Whom the first one was made for. The token has its digest.
    pub(crate) chain: PrincipalChain,
}

impl Pass {
    /// A pass for a sub-agent: this one with a block more, which says who it is
    /// for, what it may do and until when. Nothing can take the block out
    /// again. What it allows beyond this pass is not given.
    ///
    /// The server believes the name because the holder of this pass wrote it.
    pub fn narrow(
        &self,
        sub_agent: &str,
        actions: &[Action],
        until: SystemTime,
    ) -> Result<Pass, PassError> {
        let refused = |why: &str| PassError(why.into());
        // What no chain can hold is refused here and not at the server.
        let link = ChainLink::self_asserted(Kind::SubAgent, sub_agent);
        PrincipalChain::new(vec![link]).map_err(|e| PassError(e.to_string()))?;
        if actions.is_empty() {
            return Err(refused("it would allow nothing"));
        }
        let token = Token::read(&self.token);
        let token = token.ok_or_else(|| refused("it is not one this version reads"))?;

        let mut block = Block::new(token.symbols, Some(sub_agent));
        block.expires(seconds(until));
        block.check_operation(actions);
        let previous = Some(token.signature);
        let token = token.blocks.sign(&token.key, &block.finish(), previous);
        Ok(Pass {
            token: token.map_err(|e| PassError(e.to_string()))?,
            chain: self.chain.clone(),
        })
    }

    /// The first one, for whom the chain says.
    #[cfg(feature = "server")]
    pub(crate) fn root(
        key: &SigningKey,
        organisation: &str,
        core: &str,
        actions: &[Action],
        until: SystemTime,
        chain: PrincipalChain,
    ) -> Result<Pass, crag_crypto::Error> {
        let mut block = Block::new(Vec::new(), None);
        block.text_fact("organisation", organisation);
        block.text_fact("core", core);
        for action in actions {
            block.text_fact("right", action.as_str());
        }
        let digest = Proto::default().bytes(5, &chain.digest());
        block.fact("chain", digest);
        block.expires(seconds(until));
        let token = Proto::default().sign(key, &block.finish(), None)?;
        Ok(Pass { token, chain })
    }
}

/// Seconds since 1970, which is what a Biscuit counts in.
fn seconds(time: SystemTime) -> u64 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// A Biscuit taken apart, as far as it takes to add a block.
struct Token<'a> {
    /// All of it but the secret at its end.
    blocks: Proto,
    /// The strings its blocks refer to by number.
    symbols: Vec<String>,
    /// The last block's.
    signature: &'a [u8],
    /// Signs the next block. The last one has its public half.
    key: SigningKey,
}

impl Token<'_> {
    fn read(token: &[u8]) -> Option<Token<'_>> {
        let mut blocks = Proto::default();
        let mut symbols = Vec::new();
        let mut signature = None;
        let mut next = None;
        let mut secret = None;
        for (number, value) in fields(token)? {
            match number {
                2 | 3 => {
                    blocks = blocks.bytes(number, value);
                    let block = fields(value)?;
                    let get = |number| block.iter().find(|f| f.0 == number).map(|f| f.1);
                    // One that a third party signed has numbers of its own. A
                    // server takes none.
                    if get(4).is_some() {
                        return None;
                    }
                    signature = get(3);
                    next = fields(get(2)?)?.first().map(|f| f.1);
                    for (_, text) in fields(get(1)?)?.iter().filter(|f| f.0 == 1) {
                        symbols.push(String::from_utf8(text.to_vec()).ok()?);
                    }
                }
                // It is not there when the token was sealed.
                4 => secret = fields(value)?.iter().find(|f| f.0 == 1).map(|f| f.1),
                _ => return None,
            }
        }
        let key = SigningKey::from_seed(secret?.try_into().ok()?).ok()?;
        // Not so when the keys are not Ed25519.
        if key.verifying_key().as_bytes()[..] != *next? {
            return None;
        }
        Some(Token {
            blocks,
            symbols,
            signature: signature?,
            key,
        })
    }
}

/// The strings every token knows, by number: "Symbol table". A token's own are
/// numbered from 1024.
const SYMBOLS: [&str; 28] = [
    "read",
    "write",
    "resource",
    "operation",
    "right",
    "time",
    "role",
    "owner",
    "tenant",
    "namespace",
    "user",
    "team",
    "service",
    "admin",
    "email",
    "group",
    "member",
    "ip_address",
    "client",
    "client_ip",
    "domain",
    "path",
    "version",
    "cluster",
    "node",
    "hostname",
    "nonce",
    "query",
];

/// A block under construction: the message `Block`, facts first.
struct Block {
    /// The strings of the blocks before it, and then its own.
    symbols: Vec<String>,
    /// How many are not its own.
    known: usize,
    context: Option<String>,
    facts: Proto,
    checks: Proto,
}

impl Block {
    /// `context` is text that is signed and that no rule sees. A sub-agent's
    /// name goes there.
    fn new(symbols: Vec<String>, context: Option<&str>) -> Block {
        Block {
            known: symbols.len(),
            symbols,
            context: context.map(String::from),
            facts: Proto::default(),
            checks: Proto::default(),
        }
    }

    fn symbol(&mut self, text: &str) -> u64 {
        if let Some(i) = SYMBOLS.iter().position(|known| *known == text) {
            return i as u64;
        }
        let i = self.symbols.iter().position(|known| known == text);
        let i = i.unwrap_or_else(|| {
            self.symbols.push(text.into());
            self.symbols.len() - 1
        });
        1024 + i as u64
    }

    /// The message `Predicate`: `name(term)`.
    fn predicate(&mut self, name: &str, term: Proto) -> Proto {
        let name = self.symbol(name);
        Proto::default().number(1, name).message(2, term)
    }

    /// `term` is the message `Term`.
    fn fact(&mut self, name: &str, term: Proto) {
        let predicate = self.predicate(name, term);
        let fact = Proto::default().message(1, predicate);
        self.facts = std::mem::take(&mut self.facts).message(4, fact);
    }

    fn text(&mut self, text: &str) -> Proto {
        let symbol = self.symbol(text);
        Proto::default().number(3, symbol)
    }

    #[cfg(feature = "server")]
    fn text_fact(&mut self, name: &str, text: &str) {
        // The name gets the first number, as in the library.
        self.symbol(name);
        let term = self.text(text);
        self.fact(name, term);
    }

    /// The message `Rule` as it is in a check, `query() <- body`.
    fn query(body: Proto) -> Proto {
        const QUERY: u64 = 27;
        let head = Proto::default().number(1, QUERY);
        Proto::default().message(1, head).message(2, body)
    }

    fn check(&mut self, queries: impl IntoIterator<Item = Proto>) {
        let check = Proto::default();
        let check = queries
            .into_iter()
            .fold(check, |c, query| c.message(1, query));
        self.checks = std::mem::take(&mut self.checks).message(6, check);
    }

    /// `check if operation("read") or operation("append")`
    fn check_operation(&mut self, actions: &[Action]) {
        let mut queries = Vec::new();
        for action in actions {
            let action = self.text(action.as_str());
            queries.push(Block::query(self.predicate("operation", action)));
        }
        self.check(queries);
    }

    /// `expires(END); check if time($time), $time <= END`
    ///
    /// The check is what ends the pass. The fact tells the server when, so that
    /// what it grants ends no later.
    fn expires(&mut self, end: u64) {
        let end = Proto::default().number(4, end);
        self.fact("expires", end.clone());
        let variable = Proto::default().number(1, self.symbol("time"));
        let value = |term| Proto::default().message(1, term);
        const LESS_OR_EQUAL: u64 = 2;
        let compare = Proto::default().number(1, LESS_OR_EQUAL);
        let expression = Proto::default()
            .message(1, value(variable.clone()))
            .message(1, value(end))
            .message(1, Proto::default().message(3, compare));
        let query = Block::query(self.predicate("time", variable));
        self.check([query.message(3, expression)]);
    }

    fn finish(self) -> Vec<u8> {
        let mut block = Proto::default();
        for symbol in &self.symbols[self.known..] {
            block = block.bytes(1, symbol.as_bytes());
        }
        if let Some(context) = &self.context {
            block = block.bytes(2, context.as_bytes());
        }
        /// Datalog 3.0: nothing here needs a later one.
        const VERSION: u64 = 3;
        let mut block = block.number(3, VERSION).0;
        block.extend(self.facts.0);
        block.extend(self.checks.0);
        block
    }
}

/// A protobuf message, field by field.
#[derive(Clone, Default)]
struct Proto(Vec<u8>);

impl Proto {
    fn varint(&mut self, mut value: u64) {
        while value > 0x7f {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn number(mut self, field: u64, value: u64) -> Proto {
        self.varint(field << 3);
        self.varint(value);
        self
    }

    fn bytes(mut self, field: u64, value: &[u8]) -> Proto {
        self.varint(field << 3 | 2);
        self.varint(value.len() as u64);
        self.0.extend(value);
        self
    }

    fn message(self, field: u64, value: Proto) -> Proto {
        self.bytes(field, &value.0)
    }

    /// These blocks and one more, signed by `key`, and the seed of a new key
    /// for the block after that. `previous` is the signature of the block
    /// before it, and only the first has none.
    fn sign(
        self,
        key: &SigningKey,
        block: &[u8],
        previous: Option<&[u8]>,
    ) -> Result<Vec<u8>, crag_crypto::Error> {
        let next = SigningKey::generate()?;
        let public = next.verifying_key();
        let signature = key.sign(Message::external(&signed(block, &public, previous)));

        const ED25519: u64 = 0;
        let public = Proto::default()
            .number(1, ED25519)
            .bytes(2, public.as_bytes());
        let signed = Proto::default()
            .bytes(1, block)
            .message(2, public)
            .bytes(3, &signature)
            .number(5, SIGNATURE_VERSION.into());
        let field = if previous.is_none() { 2 } else { 3 };
        let proof = Proto::default().bytes(1, next.expose_seed());
        Ok(self.message(field, signed).message(4, proof).0)
    }
}

/// "Version 0" is deprecated.
const SIGNATURE_VERSION: u32 = 1;

/// What is signed: "Signed payload generation", version 1.
fn signed(block: &[u8], next: &VerifyingKey, previous: Option<&[u8]>) -> Vec<u8> {
    let version = SIGNATURE_VERSION.to_le_bytes();
    let mut parts: Vec<&[u8]> = vec![
        b"\0BLOCK\0\0VERSION\0",
        &version,
        b"\0PAYLOAD\0",
        block,
        // Ed25519 is number 0, in four bytes.
        b"\0ALGORITHM\0\0\0\0\0\0NEXTKEY\0",
        next.as_bytes(),
    ];
    if let Some(signature) = previous {
        parts.extend([&b"\0PREVSIG\0"[..], signature]);
    }
    parts.concat()
}

/// For each block of a token, the digest of the evidence for it: the token up
/// to that block, without the secret at its end. All its signatures can be
/// checked with the server's public key.
#[cfg(feature = "server")]
pub(crate) fn evidence(token: &[u8]) -> Option<Vec<[u8; 32]>> {
    let mut blocks = Proto::default();
    let mut digests = Vec::new();
    for (number, value) in fields(token)? {
        if matches!(number, 2 | 3) {
            blocks = blocks.bytes(number, value);
            digests.push(crate::evidence_digest(&blocks.0));
        }
    }
    Some(digests)
}

/// The fields of a protobuf message that hold bytes: each one's number and
/// what is in it. `None` when it is not a message, or one with a number of
/// fixed size, which a Biscuit has nowhere.
fn fields(mut message: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    let mut fields = Vec::new();
    while !message.is_empty() {
        let tag = varint(&mut message)?;
        let value = varint(&mut message)?;
        match tag & 7 {
            0 => {}
            2 => {
                let length = usize::try_from(value).ok()?;
                let (bytes, rest) = message.split_at_checked(length)?;
                fields.push((tag >> 3, bytes));
                message = rest;
            }
            _ => return None,
        }
    }
    Some(fields)
}

fn varint(from: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = from.split_first()?;
        *from = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;
    use biscuit_auth::{Algorithm, Biscuit, BlockBuilder, PublicKey};
    use std::time::Duration;

    /// 2027-01-15T08:00:00Z
    const NOON: u64 = 1_800_000_000;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn chain() -> PrincipalChain {
        PrincipalChain::new(vec![ChainLink::self_asserted(Kind::Agent, "main")]).unwrap()
    }

    /// Named so that some of its strings are among those every token knows.
    fn first(key: &SigningKey) -> Pass {
        let actions = [Action::Read, Action::Append];
        Pass::root(key, "admin", "admin/time", &actions, at(NOON), chain()).unwrap()
    }

    /// The library with its own cryptography, as anyone else would use it.
    fn library(pass: &Pass, key: &SigningKey) -> Biscuit {
        let root = key.verifying_key();
        let root = PublicKey::from_bytes(root.as_bytes(), Algorithm::Ed25519).unwrap();
        Biscuit::from(&pass.token, root).unwrap()
    }

    /// The bytes of a token's last block.
    fn last_block(token: &[u8]) -> Vec<u8> {
        let blocks = fields(token).unwrap();
        let last = blocks.iter().rfind(|f| f.0 != 4).unwrap();
        fields(last.1).unwrap()[0].1.to_vec()
    }

    #[test]
    fn a_block_is_what_the_library_writes() {
        let key = SigningKey::generate().unwrap();
        let pass = first(&key);
        let chain = crag_crypto::encoding::hex(&chain().digest());
        let source = format!(
            r#"organisation("admin"); core("admin/time"); right("read"); right("append");
               chain(hex:{chain}); expires(2027-01-15T08:00:00Z);
               check if time($time), $time <= 2027-01-15T08:00:00Z;"#
        );
        let block = BlockBuilder::new().code(source).unwrap();
        assert_eq!(last_block(&pass.token), block.to_vec().unwrap());

        // The later blocks use the strings of those before them.
        let actions = [Action::Append, Action::Check, Action::Admin];
        let second = pass.narrow("reviewer", &actions, at(NOON - 60)).unwrap();
        let third = second.narrow("core", &[Action::Check], at(0)).unwrap();
        for (before, after, source, name) in [
            (
                &pass,
                &second,
                r#"expires(2027-01-15T07:59:00Z);
                   check if time($time), $time <= 2027-01-15T07:59:00Z;
                   check if operation("append") or operation("check") or operation("admin");"#,
                "reviewer",
            ),
            (
                &second,
                &third,
                r#"expires(1970-01-01T00:00:00Z);
                   check if time($time), $time <= 1970-01-01T00:00:00Z;
                   check if operation("check");"#,
                "core",
            ),
        ] {
            let block = BlockBuilder::new().context(name.into());
            let theirs = library(before, &key).append(block.code(source).unwrap());
            let theirs = theirs.unwrap().to_vec().unwrap();
            assert_eq!(last_block(&after.token), last_block(&theirs), "{name}");
            // And the token around it.
            assert_eq!(library(after, &key).to_vec().unwrap(), after.token);
        }
        // "Version 0" of the signatures is deprecated, and the library would
        // have used it.
        let blocks = fields(&third.token).unwrap();
        for (_, block) in blocks.iter().filter(|f| f.0 != 4) {
            assert!(block.ends_with(&[5 << 3, 1]));
        }
    }

    #[test]
    fn each_block_leaves_the_ones_before_it_as_they_are() {
        let key = SigningKey::generate().unwrap();
        let pass = first(&key);
        let second = pass.narrow("a", &[Action::Read], at(NOON)).unwrap();
        let third = second.narrow("b", &[Action::Read], at(NOON)).unwrap();
        let digests = |pass: &Pass| evidence(&pass.token).unwrap();
        assert_eq!(digests(&third).len(), 3);
        assert_eq!(digests(&third)[..2], digests(&second)[..]);
        assert_eq!(digests(&second)[..1], digests(&pass)[..]);

        // The evidence is the token without its secret.
        let secret = fields(&second.token).unwrap().pop().unwrap();
        assert_eq!(secret.0, 4);
        let without = &second.token[..second.token.len() - secret.1.len() - 2];
        assert_eq!(digests(&second)[1], crate::evidence_digest(without));

        // The same narrowing twice gives two tokens.
        let again = pass.narrow("a", &[Action::Read], at(NOON)).unwrap();
        assert_ne!(digests(&again)[1], digests(&second)[1]);
    }

    #[test]
    fn a_name_no_chain_can_hold_and_a_pass_for_nothing_are_refused() {
        let pass = first(&SigningKey::generate().unwrap());
        let why = |name: &str, actions: &[Action]| {
            let Err(PassError(why)) = pass.narrow(name, actions, at(NOON)) else {
                panic!("{name}")
            };
            why
        };
        assert!(why("", &[Action::Read]).contains("no subject"));
        assert!(why("a\nb", &[Action::Read]).contains("control characters"));
        assert!(why("a", &[]).contains("nothing"));
    }

    #[test]
    fn what_is_not_a_token_is_not_narrowed() {
        let good = first(&SigningKey::generate().unwrap());
        let narrow = |token: &[u8]| {
            let pass = Pass {
                token: token.to_vec(),
                chain: chain(),
            };
            pass.narrow("a", &[Action::Read], at(NOON)).map(|_| ())
        };
        assert_eq!(narrow(&good.token), Ok(()));
        for length in 0..good.token.len() {
            assert!(narrow(&good.token[..length]).is_err(), "{length}");
        }
        // A field that says it is longer than it is, and one as long as a
        // number can say.
        assert_eq!(fields(&[1 << 3 | 2, 1, 7]), Some(vec![(1, &[7][..])]));
        assert_eq!(fields(&[1 << 3 | 2, 2, 7]), None);
        let long = [&[4 << 3 | 2][..], &[0xff; 9], &[1]].concat();
        assert!(narrow(&[&good.token[..], &long].concat()).is_err());
        assert!(narrow(&[&good.token[..], &[0xff; 11]].concat()).is_err());
        // A number of a fixed size, and a field that a token does not have.
        assert!(narrow(&[&good.token[..], &[5 << 3 | 1, 0]].concat()).is_err());
        assert!(narrow(&[&good.token[..], &[5 << 3 | 2, 0]].concat()).is_err());
    }
}
