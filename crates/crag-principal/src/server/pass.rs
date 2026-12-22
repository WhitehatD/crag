//! Checking a pass, and who it makes of its holder.

use super::policy::Core;
use super::{at, since_1970, Error, Verified, Verifier};
use crate::{Action, ChainLink, Kind, Method, Pass, PrincipalChain, Vouch};
use biscuit_auth::builder::{Binary, Check, Fact, Op, Term, Unary};
use biscuit_auth::datalog::SymbolTable;
use biscuit_auth::{error, Algorithm, Signature};
use biscuit_auth::{AuthorizerBuilder, AuthorizerLimits, Biscuit, UnverifiedBiscuit};
use biscuit_auth::{SerializePrivateKey, SerializePublicKey, Sign, Verify};
use crag_crypto::{ed25519, Message};
use rand_core::{CryptoRng, Rng};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

/// The most bytes of a pass. The first is about 300, and each sub-agent adds
/// about 250.
const MAX_PASS: usize = 16 << 10;

/// The most bytes of one text or `hex:` in a block that a holder added. Text is
/// copied for each place that names it.
const LONGEST: usize = 256;

/// The most of anything that a check goes through at each step: conditions,
/// operators, terms, elements of a list. Two or three do for narrowing.
const FEW: usize = 8;

/// What a pass is asked. The names of the facts about the request are those
/// that Biscuit's libraries use, so a block one of them wrote works here.
///
/// The `allow` sees the facts of the first block alone, which this server
/// signed. The checks of every block must pass ("Scopes").
const QUESTION: &str = "
    time({time});
    operation({action});
    resource({core});
    allow if organisation({organisation}), core({core}), right({action}), chain({chain});
";

impl Verifier {
    /// Checks a pass and that it allows all of `actions` in `core`, now and
    /// until it ends. Each block after the first gives a link.
    pub(super) fn verify_pass(
        &self,
        root: &ed25519::VerifyingKey,
        pass: &Pass,
        core: &Core,
        actions: &[Action],
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let bad = |why: &str| Error::Pass(why.into());
        if pass.token.len() > MAX_PASS {
            return Err(bad("it is longer than 16 KiB"));
        }
        let token = read(&pass.token, root)?;
        if token.external_public_keys().iter().any(Option::is_some) {
            return Err(bad("a third party signed a block of it"));
        }

        let facts = facts(&token)?;
        let end = end(&facts).ok_or_else(|| bad("it does not say when it ends"))?;
        let now = since_1970(now) as u64;
        if now >= end {
            return Err(Error::Expired);
        }
        for action in actions {
            // At its end too: a block that ends it sooner and does not say so
            // would let a grant outlive it.
            for time in [now, end] {
                let params = HashMap::from([
                    ("time".into(), Term::Date(time)),
                    ("action".into(), action.as_str().into()),
                    ("core".into(), core.id.as_str().into()),
                    ("organisation".into(), core.organisation.as_str().into()),
                    ("chain".into(), pass.chain.digest()[..].into()),
                ]);
                let question = AuthorizerBuilder::new()
                    .set_limits(limits())
                    .code_with_params(QUESTION, params, HashMap::new());
                let answer = question.and_then(|q| q.build(&token)?.authorize());
                if answer.is_err() {
                    let why = format!("it does not allow {action} in {}", core.name);
                    return Err(Error::Pass(why));
                }
            }
        }
        Ok(Verified {
            chain: self.with_sub_agents(&token, &pass.chain)?,
            expires_at: at(end as i64),
        })
    }

    /// The chain the pass was made for, and a link for each time it was
    /// narrowed since.
    fn with_sub_agents(
        &self,
        token: &Biscuit<SecretKey>,
        chain: &PrincipalChain,
    ) -> Result<PrincipalChain, Error> {
        let bad = |why: &str| Error::Pass(why.into());
        // In the one form the library writes, however it was sent.
        let bytes = token.to_vec().map_err(|_| bad("it cannot be written"))?;
        let evidence = crate::pass::evidence(&bytes).ok_or_else(|| bad("it cannot be read"))?;
        let mut links = chain.links().to_vec();
        for (evidence_digest, name) in evidence.into_iter().zip(token.context()).skip(1) {
            links.push(ChainLink {
                kind: Kind::SubAgent,
                subject: name.ok_or_else(|| bad("a block of it does not name a sub-agent"))?,
                attributes: BTreeMap::new(),
                vouch: Vouch::Issuer {
                    iss: self.audience.clone(),
                    method: Method::Biscuit,
                    evidence_digest,
                },
            });
        }
        Ok(PrincipalChain::new(links)?)
    }
}

/// Reads a token and checks its signatures.
fn read(token: &[u8], root: &ed25519::VerifyingKey) -> Result<Biscuit<SecretKey>, Error> {
    let token = UnverifiedBiscuit::from_with_symbols(token, SymbolTable::new());
    // The library's own errors can quote what they could not read.
    let token = token.map_err(|_| Error::Pass("it is not a Biscuit that is read here".into()))?;
    let token = token.verify(|_| Ok(PublicKey(*root)));
    token.map_err(|_| Error::Signature)
}

/// The facts of all blocks, once it is known that the checks beside them cost
/// little to run. Nothing is run here.
///
/// Whoever holds a pass can add any block, and the limits of a run do not bound
/// what one costs: a step is one operator, be it a regular expression or a text
/// joined to itself, and the clock is read between checks. So a block may have
/// facts, and checks that compare a few values. A rule, and an operator that
/// makes a new value or takes a program of its own, are refused.
///
/// The library has such limits for reading, `DeserializationLimits`, but only
/// for tokens with its own kind of key, and that would run its cryptography.
fn facts(token: &Biscuit<SecretKey>) -> Result<Vec<Fact>, Error> {
    let short = |block| {
        let texts = token.block_symbols(block);
        texts.is_ok_and(|texts| texts.iter().all(|text| text.len() <= LONGEST))
    };
    if (1..token.block_count()).all(short) {
        let all = AuthorizerBuilder::new().build(token);
        let all = all.map_err(|_| Error::Pass("it cannot be read".into()))?;
        let (facts, rules, checks, _) = all.dump();
        let mut terms = facts.iter().map(|fact| &fact.predicate.terms);
        if rules.is_empty() && terms.all(|t| are_few(t)) && checks.iter().all(is_cheap) {
            return Ok(facts);
        }
    }
    let why = "a block of it has more than facts, and checks that compare a few values";
    Err(Error::Pass(why.into()))
}

/// Whether each step of a check is a small one.
fn is_cheap(check: &Check) -> bool {
    let cheap = |op: &Op| match op {
        Op::Value(term) => are_few(std::slice::from_ref(term)),
        Op::Unary(op) => matches!(op, Unary::Negate | Unary::Parens),
        Op::Binary(op) => matches!(
            op,
            Binary::LessThan
                | Binary::GreaterThan
                | Binary::LessOrEqual
                | Binary::GreaterOrEqual
                | Binary::Equal
                | Binary::NotEqual
                | Binary::HeterogeneousEqual
                | Binary::HeterogeneousNotEqual
                | Binary::Contains
        ),
        Op::Closure(..) => false,
    };
    check.queries.iter().all(|query| {
        let mut predicates = query.body.iter().chain([&query.head]);
        let mut expressions = query.expressions.iter();
        query.body.len() <= FEW
            && predicates.all(|predicate| are_few(&predicate.terms))
            && query.expressions.len() <= FEW
            && expressions.all(|e| e.ops.len() <= FEW && e.ops.iter().all(cheap))
    })
}

/// Whether these are a few values, or lists of a few.
fn are_few(terms: &[Term]) -> bool {
    let is_one = |term: &Term| match term {
        Term::Set(_) | Term::Array(_) | Term::Map(_) => false,
        Term::Bytes(bytes) => bytes.len() <= LONGEST,
        _ => true,
    };
    let is_small = |term: &Term| match term {
        Term::Set(terms) => terms.len() <= FEW && terms.iter().all(is_one),
        Term::Array(terms) => terms.len() <= FEW && terms.iter().all(is_one),
        term => is_one(term),
    };
    terms.len() <= FEW && terms.iter().all(is_small)
}

/// When the first of its blocks ends, in seconds since 1970. A block can only
/// make that sooner.
fn end(facts: &[Fact]) -> Option<u64> {
    let ends = facts.iter().filter(|fact| fact.predicate.name == "expires");
    let end = |fact: &Fact| match fact.predicate.terms[..] {
        [Term::Date(end)] => Some(end),
        _ => None,
    };
    ends.map(end).min()?
}

/// The library's own count of steps, a thousand, stops checks that try every
/// combination of many facts, and [`facts`] has seen to it that a step is a
/// small one. Its usual millisecond would also stop a good pass on a busy
/// machine.
fn limits() -> AuthorizerLimits {
    AuthorizerLimits {
        max_time: Duration::from_secs(1),
        ..AuthorizerLimits::default()
    }
}

/// The keys of a Biscuit, so that `crag-crypto` checks its signatures and not
/// the library. Every key is Ed25519; a block with another kind is not read.
#[derive(Clone, PartialEq)]
struct PublicKey(ed25519::VerifyingKey);

#[derive(Clone)]
struct SecretKey(Arc<ed25519::SigningKey>);

fn key_error(e: impl std::fmt::Display) -> error::Format {
    error::Format::InvalidKey(e.to_string())
}

fn thirty_two(algorithm: Algorithm, bytes: &[u8]) -> Result<&[u8; 32], error::Format> {
    match algorithm {
        Algorithm::Ed25519 => bytes.try_into().map_err(key_error),
        _ => Err(key_error("not an Ed25519 key")),
    }
}

impl Verify for PublicKey {
    fn verify_signature(&self, data: &[u8], signature: &Signature) -> Result<(), error::Format> {
        let verified = self.0.verify(Message::external(data), signature.to_bytes());
        verified.map_err(|e| {
            error::Format::Signature(error::Signature::InvalidSignature(e.to_string()))
        })
    }

    fn algorithm(&self) -> Algorithm {
        Algorithm::Ed25519
    }
}

impl SerializePublicKey for PublicKey {
    fn from_bytes_and_algorithm(algorithm: Algorithm, bytes: &[u8]) -> Result<Self, error::Format> {
        let key = ed25519::VerifyingKey::from_bytes(thirty_two(algorithm, bytes)?);
        key.map(PublicKey).map_err(key_error)
    }

    fn to_bytes(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }
}

impl Sign for SecretKey {
    type PublicKey = PublicKey;

    fn sign(&self, data: &[u8]) -> Result<Signature, error::Format> {
        Signature::from_bytes(&self.0.sign(Message::external(data)))
    }

    fn public(&self) -> PublicKey {
        PublicKey(self.0.verifying_key())
    }

    fn algorithm(&self) -> Algorithm {
        Algorithm::Ed25519
    }
}

impl SerializePrivateKey for SecretKey {
    fn new_with_rng<R: Rng + CryptoRng + ?Sized>(_: Algorithm, rng: &mut R) -> Self {
        let mut seed = Zeroizing::new([0; 32]);
        rng.fill_bytes(&mut *seed);
        let key = ed25519::SigningKey::from_seed(&seed).expect("any 32 bytes are a key");
        SecretKey(Arc::new(key))
    }

    fn from_bytes_and_algorithm(algorithm: Algorithm, bytes: &[u8]) -> Result<Self, error::Format> {
        let key = ed25519::SigningKey::from_seed(thirty_two(algorithm, bytes)?);
        key.map(|key| SecretKey(Arc::new(key))).map_err(key_error)
    }

    fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.0.expose_seed().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Fetch;
    use biscuit_auth::builder::fact;
    use biscuit_auth::{BlockBuilder, ThirdPartyRequest};
    use crag_crypto::encoding::unhex;

    const NOW: i64 = 1_800_000_000;
    const HOUR: i64 = 3600;

    struct Nowhere;

    impl Fetch for Nowhere {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            panic!("{url} was asked for")
        }
    }

    fn chain() -> PrincipalChain {
        PrincipalChain::new(vec![ChainLink::self_asserted(Kind::Agent, "main")]).unwrap()
    }

    fn core(organisation: &str, id: &str) -> Core {
        Core {
            id: id.into(),
            name: format!("the core {id}"),
            organisation: organisation.into(),
            personal: false,
        }
    }

    /// A server's key, and a pass to read and append in `acme/notes` for an
    /// hour.
    struct Setup {
        key: ed25519::SigningKey,
        pass: Pass,
    }

    fn setup() -> Setup {
        let key = ed25519::SigningKey::generate().unwrap();
        let actions = [Action::Read, Action::Append];
        let end = at(NOW + HOUR);
        let pass = Pass::root(&key, "acme", "acme/notes", &actions, end, chain()).unwrap();
        Setup { key, pass }
    }

    impl Setup {
        fn verify_in(
            &self,
            core: &Core,
            pass: &Pass,
            actions: &[Action],
        ) -> Result<Verified, Error> {
            let server = Verifier::new("https://crag.example", Nowhere);
            server.verify_pass(&self.key.verifying_key(), pass, core, actions, at(NOW))
        }

        fn verify(&self, pass: &Pass, actions: &[Action]) -> Result<Verified, Error> {
            self.verify_in(&core("acme", "acme/notes"), pass, actions)
        }

        /// The pass with a block that someone wrote with the library.
        fn with(&self, block: BlockBuilder) -> Pass {
            let token = read(&self.pass.token, &self.key.verifying_key()).unwrap();
            Pass {
                token: token.append(block).unwrap().to_vec().unwrap(),
                chain: chain(),
            }
        }

        fn with_code(&self, code: &str) -> Pass {
            let block = BlockBuilder::new().context("a".into());
            self.with(block.code(code).unwrap())
        }
    }

    fn refused(result: Result<Verified, Error>) -> String {
        match result {
            Err(Error::Pass(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    /// Tokens of the Biscuit project, and what is wrong with each: with it as
    /// it is, and with it as one to narrow.
    #[test]
    fn the_official_tokens_are_read_as_they_should_be() {
        macro_rules! token {
            ($name:literal) => {
                (
                    $name,
                    &include_bytes!(concat!("../../tests/vectors/biscuit/", $name, ".bc"))[..],
                )
            };
        }
        const GOOD: &str = "";
        const SIGNATURE: &str = "the signature is not by the key";
        const UNREAD: &str = "it is not a Biscuit that is read here";
        let root = "1055c750b1a1505937af1537c626ba3263995c33a64758aaafb1275b0312e284";
        let root = unhex(root).unwrap().try_into().unwrap();
        let root = ed25519::VerifyingKey::from_bytes(&root).unwrap();
        for ((name, token), wrong, can_narrow) in [
            (token!("test001_basic"), GOOD, true),
            (token!("test002_different_root_key"), SIGNATURE, true),
            (token!("test003_invalid_signature_format"), SIGNATURE, true),
            (token!("test004_random_block"), UNREAD, false),
            (token!("test005_invalid_signature"), SIGNATURE, true),
            (token!("test006_reordered_blocks"), SIGNATURE, false),
            // It has a check that fails, which is not asked here.
            (token!("test009_expired_token"), GOOD, true),
            (token!("test020_sealed"), GOOD, false),
            (token!("test022_default_symbols"), GOOD, true),
            (token!("test024_third_party"), GOOD, false),
            (token!("test026_public_keys_interning"), GOOD, false),
            (token!("test034_array_map"), GOOD, true),
            // Keys that are not Ed25519.
            (token!("test036_secp256r1"), UNREAD, false),
            (token!("test037_secp256r1_third_party"), UNREAD, false),
            (token!("test039_forward_symbol_reference"), UNREAD, true),
            (token!("test040_secp384r1"), UNREAD, false),
            (token!("test041_secp384r1_third_party"), UNREAD, false),
        ] {
            let result = read(token, &root).map_err(|e| e.to_string());
            match &result {
                Ok(read) => {
                    assert_eq!(wrong, GOOD, "{name}");
                    assert_eq!(read.to_vec().unwrap(), token, "{name}");
                }
                Err(why) => assert!(!wrong.is_empty() && why.contains(wrong), "{name}: {why}"),
            }
            let pass = Pass {
                token: token.to_vec(),
                chain: chain(),
            };
            let narrowed = pass.narrow("reviewer", &[Action::Read], at(NOW));
            if let (Ok(before), Ok(after)) = (result, &narrowed) {
                let after = read(&after.token, &root).unwrap();
                assert_eq!(after.block_count(), before.block_count() + 1, "{name}");
                let context = after.context().pop().flatten();
                assert_eq!(context.as_deref(), Some("reviewer"), "{name}");
            }
            assert_eq!(narrowed.is_ok(), can_narrow, "{name}");
        }
    }

    /// Whoever holds a pass can add any block, not only those of `narrow`.
    #[test]
    fn a_block_that_the_library_wrote_narrows_like_ours() {
        let s = setup();
        let soon = "2027-01-15T08:10:00Z";
        let pass = s.with_code(&format!(
            r#"expires({soon});
               check if time($t), $t <= {soon};
               check if resource("acme/notes");
               check if operation($o), ["append", "check"].contains($o);"#
        ));
        let verified = s.verify(&pass, &[Action::Append]).unwrap();
        assert_eq!(verified.expires_at, at(NOW + 600));
        let link = verified.chain.links().last().unwrap();
        assert_eq!((link.kind, link.subject.as_str()), (Kind::SubAgent, "a"));
        assert!(refused(s.verify(&pass, &[Action::Read])).contains("does not allow read"));
        assert!(refused(s.verify(&pass, &[Action::Append, Action::Read])).contains("read"));

        let elsewhere = s.with_code(r#"check if resource("acme/ops");"#);
        assert!(refused(s.verify(&elsewhere, &[Action::Read])).contains("does not allow"));
    }

    #[test]
    fn no_block_widens_a_pass() {
        let s = setup();
        for code in [
            r#"right("admin");"#,
            r#"trusting authority, previous; right("admin"); allow("admin");"#,
        ] {
            let pass = s.with_code(code);
            assert!(s.verify(&pass, &[Action::Read]).is_ok(), "{code}");
            let why = refused(s.verify(&pass, &[Action::Admin]));
            assert!(why.contains("does not allow admin"), "{code}");
        }
        let other = s.with_code(
            r#"organisation("other"); core("other/notes"); right("read");
               core("acme/ops");"#,
        );
        for (organisation, name) in [
            ("other", "other/notes"),
            ("acme", "acme/ops"),
            ("other", "acme/notes"),
            ("acme", "other/notes"),
        ] {
            let core = core(organisation, name);
            assert!(
                s.verify_in(&core, &other, &[Action::Read]).is_err(),
                "{name}"
            );
            assert!(
                s.verify_in(&core, &s.pass, &[Action::Read]).is_err(),
                "{name}"
            );
        }
        // To say that it ends later changes nothing.
        let later = s.with_code("expires(2028-01-01T00:00:00Z);");
        let verified = s.verify(&later, &[Action::Read]).unwrap();
        assert_eq!(verified.expires_at, at(NOW + HOUR));
        let endless = fact("expires", &[Term::Date(u64::MAX)]);
        let endless = BlockBuilder::new().context("a".into()).fact(endless);
        let endless = s.with(endless.unwrap());
        let verified = s.verify(&endless, &[Action::Read]).unwrap();
        assert_eq!(verified.expires_at, at(NOW + HOUR));
    }

    #[test]
    fn a_grant_is_good_for_no_time_that_the_pass_is_not() {
        let s = setup();
        // It ends sooner than it says.
        let silent = s.with_code("check if time($t), $t <= 2027-01-15T08:10:00Z;");
        assert!(refused(s.verify(&silent, &[Action::Read])).contains("does not allow"));
        // Nor can it begin before the pass does.
        let later = s.with_code("check if time($t), $t >= 2027-01-15T08:10:00Z;");
        assert!(refused(s.verify(&later, &[Action::Read])).contains("does not allow"));
        // The word alone is enough.
        let word = s.with_code("expires(2027-01-15T08:10:00Z);");
        let verified = s.verify(&word, &[Action::Read]).unwrap();
        assert_eq!(verified.expires_at, at(NOW + 600));
        let over = s.with_code("expires(2027-01-15T08:00:00Z);");
        assert_eq!(s.verify(&over, &[Action::Read]), Err(Error::Expired));
        for nonsense in ["expires(7);", "expires(true);"] {
            let pass = s.with_code(nonsense);
            let why = refused(s.verify(&pass, &[Action::Read]));
            assert!(why.contains("does not say when it ends"), "{nonsense}");
        }
    }

    #[test]
    fn a_block_without_a_name_or_by_a_third_party_is_refused() {
        let s = setup();
        let nameless = s.with(BlockBuilder::new());
        assert!(refused(s.verify(&nameless, &[Action::Read])).contains("does not name"));
        let odd = s.with(BlockBuilder::new().context("a\nb".into()));
        assert!(matches!(
            s.verify(&odd, &[Action::Read]),
            Err(Error::Chain(_))
        ));

        let token = read(&s.pass.token, &s.key.verifying_key()).unwrap();
        let request: ThirdPartyRequest = token.third_party_request().unwrap();
        let signer = SecretKey(Arc::new(ed25519::SigningKey::generate().unwrap()));
        let block = BlockBuilder::new().context("a".into());
        let block = request.create_block(&signer, block).unwrap();
        let token = token.append_third_party(signer.public(), block).unwrap();
        let pass = Pass {
            token: token.to_vec().unwrap(),
            chain: chain(),
        };
        assert!(refused(s.verify(&pass, &[Action::Read])).contains("third party"));
    }

    /// Each is quick to send. The first would have the server compile a regular
    /// expression 600 times, for most of a minute, and the third keep 80 MB of
    /// joined text. With longer ones it would be a gigabyte.
    #[test]
    fn a_block_that_does_more_than_compare_a_few_values_is_not_run() {
        let s = setup();
        let many = |n: usize, one: &str, between: &str| vec![one; n].join(between);
        let text = "x".repeat(LONGEST + 1);
        for code in [
            format!(
                r#"check if {};"#,
                many(600, r#""".matches("(?:\\w{200})?")"#, ", ")
            ),
            r#"check if operation($o), $o.matches("read");"#.into(),
            format!(
                r#"t("{}"); check if t($t), {} == "";"#,
                &text[..LONGEST],
                many(800, "$t", " + ")
            ),
            r#"check if operation($o), $o + "" == "read";"#.into(),
            r#"check if operation($o), ["read"].any($x -> $x == $o);"#.into(),
            r#"check if operation($o), $o == "read" || $o == "append";"#.into(),
            r#"check if {"read"}.union({"append"}).contains("read");"#.into(),
            r#"check if operation($o), $o.length() == 4;"#.into(),
            // Rules, whatever they are for.
            r#"right("admin") <- operation("admin");"#.into(),
            r#"right("admin") <- operation("admin") trusting previous;"#.into(),
            // Long texts, long lists, and lists in lists.
            format!(r#"t("{text}");"#),
            format!("t(hex:{});", many(LONGEST + 1, "00", "")),
            format!("t([{}]);", many(FEW + 1, "1", ", ")),
            "check if [[1]].contains([1]);".into(),
            r#"check if {"a": 1}.contains("a");"#.into(),
            // Much to do at each step.
            format!("check if {};", many(FEW + 1, "true", ", ")),
            format!("check if {};", many(FEW + 1, "time($t)", ", ")),
            format!("check if {}true;", many(FEW, "!", "")),
            format!("t({});", many(FEW + 1, "1", ", ")),
        ] {
            let why = refused(s.verify(&s.with_code(&code), &[Action::Read]));
            assert!(why.contains("compare a few values"), "{why}: {code}");
        }

        // What there may be, and as much as there may be of it.
        let list = many(FEW, "1", ", ");
        for code in [
            r#"check if operation($o), {"read", "check"}.contains($o);"#.into(),
            r#"check if !("read" != "read"); check if "read" === "read", 1 !== 2;"#.into(),
            "check all time($t), $t > 2027-01-01T00:00:00Z; reject if 2 < 1;".into(),
            format!(r#"t("{}");"#, &text[..LONGEST]),
            format!("t({list}); check if t({list}), [{list}].contains(1);"),
            format!(
                "check if {}, {};",
                many(FEW, "time($t)", ", "),
                many(FEW, "true", ", ")
            ),
            format!("check if {};", many(20, "2 < 1", " or ") + " or true"),
        ] {
            let verified = s.verify(&s.with_code(&code), &[Action::Read]);
            assert!(verified.is_ok(), "{verified:?}: {code}");
        }
    }

    #[test]
    fn checks_that_try_every_combination_are_stopped() {
        let s = setup();
        let numbers: String = (0..40).map(|n| format!("n({n});")).collect();
        let pass = s.with_code(&format!(
            "{numbers} check if n($a), n($b), n($c), n($d), $a == 40;"
        ));
        let start = std::time::Instant::now();
        assert!(refused(s.verify(&pass, &[Action::Read])).contains("does not allow"));
        assert!(start.elapsed() < Duration::from_secs(5));

        let mut long = s.pass.clone();
        long.token.resize(MAX_PASS + 1, 0);
        assert!(refused(s.verify(&long, &[Action::Read])).contains("16 KiB"));
    }

    #[test]
    fn a_changed_pass_is_refused() {
        let s = setup();
        let end = at(NOW + 600);
        let pass = s.pass.narrow("reviewer", &[Action::Read], end).unwrap();
        assert!(s.verify(&pass, &[Action::Read]).is_ok());
        let with = |token: Vec<u8>| Pass {
            token,
            chain: chain(),
        };
        for i in 0..pass.token.len() {
            for flip in [1, 0x80] {
                let mut token = pass.token.clone();
                token[i] ^= flip;
                let result = s.verify(&with(token), &[Action::Read]);
                assert!(result.is_err(), "byte {i} ^ {flip}");
            }
        }

        // The sub-agent's secret does not fit the first pass.
        let secret = pass.token[pass.token.len() - 32..].to_vec();
        let first = s.pass.token.len() - 32;
        let undone = [&s.pass.token[..first], &secret].concat();
        assert_eq!(
            s.verify(&with(undone), &[Action::Read]),
            Err(Error::Signature)
        );

        // Another server's key.
        let other = setup();
        assert_eq!(other.verify(&pass, &[Action::Read]), Err(Error::Signature));

        // Another chain than the one it was made for.
        let mut other = pass.clone();
        other.chain =
            PrincipalChain::new(vec![ChainLink::self_asserted(Kind::Agent, "boss")]).unwrap();
        assert!(refused(s.verify(&other, &[Action::Read])).contains("does not allow"));
    }

    #[test]
    fn a_sealed_pass_works_and_goes_no_further() {
        let s = setup();
        let token = read(&s.pass.token, &s.key.verifying_key()).unwrap();
        let sealed = Pass {
            token: token.seal().unwrap().to_vec().unwrap(),
            chain: chain(),
        };
        assert!(s.verify(&sealed, &[Action::Read]).is_ok());
        assert!(sealed.narrow("a", &[Action::Read], at(NOW)).is_err());
    }
}
