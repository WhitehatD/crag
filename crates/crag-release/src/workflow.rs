//! The signature of the workflow that builds crag, checked without a network.
//!
//! GitHub vouches for a running workflow, and Sigstore's certificate authority
//! (Fulcio) gives it a certificate for ten minutes that says which one it is. With
//! that it signs, and the signature is put into a public log (Rekor). There is no
//! key to steal afterwards, and no signature that nobody can see.
//!
//! What is checked, in this order:
//!
//! 1. The certificate is signed by the authority's key, which is in this program.
//!    Nothing else of it is read before.
//! 2. It was given to `release.yml` of crag's repository, known by its number and its
//!    owner's (a name can be given away and taken by somebody else), at a tag, on a
//!    machine of GitHub's own.
//! 3. The file was signed with the key in it.
//! 4. The log took in this very signature while the certificate was good, by the log's
//!    own word, and it is in the tree that the log signed.
//!
//! What it does not check: the receipt of the list certificates are put on, and that
//! independent witnesses saw the log. Nobody witnesses Rekor. A release never
//! rests on this alone ([`crate::NEEDED`]).

use crate::der::{self, Der};
use crag_crypto::encoding::{base64, hex, unbase64};
use crag_crypto::{p256, p384, sha256, Message};
use crag_tlog::{verify_inclusion, Hash, Tree};
use serde::Deserialize;

/// The public key of Fulcio's intermediate, `O=sigstore.dev, CN=sigstore-intermediate`,
/// good until October 2031. It signs every certificate.
const AUTHORITY: &str =
    "BPEVUv8rB/jTr7g2cjyGbYpYFBfTZWq2KQHfRz9bwQR9VOQle+y0ku7NGYh+JxOx7+6bUui770f0k5O/\
     fC1YDMy5SeB3iHxd7R0mnsS3GKUgEq9ZEtDf0YASc//Y1gol5w==";

/// The public key of Rekor, in the DER it is named by: its SHA-256 is the log's id.
const LOG: &str =
    "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwrkBbmLSGtks4L3qX6yYY0z\
     ufBnhC8Ur/iy55GhWP/9A/bY2LhC30M9+RYtw==";

/// Which workflow is believed, and who vouches for it.
#[derive(Debug, Clone)]
pub struct Trusted {
    authority: p384::VerifyingKey,
    /// The log's key as DER, and as a key.
    log: (Vec<u8>, p256::VerifyingKey),
    /// The workflow, and what stands between it and the tag.
    workflow: String,
    at: &'static str,
    repository: String,
    owner: String,
}

impl Trusted {
    /// The workflow that releases crag.
    pub fn crag() -> Trusted {
        let authority = unbase64(AUTHORITY).expect("it is base64");
        let log = unbase64(LOG).expect("it is base64");
        Trusted {
            authority: p384::VerifyingKey::from_sec1(&authority).expect("it is a P-384 key"),
            log: (log.clone(), point_of(Der(&log)).expect("it is a P-256 key")),
            workflow: "https://github.com/WhitehatD/crag/.github/workflows/release.yml".into(),
            at: "@refs/tags/",
            repository: "1197860288".into(),
            owner: "70808336".into(),
        }
    }

    /// The same for another workflow, started at something else.
    #[cfg(test)]
    pub(crate) fn at(workflow: &str, at: &'static str) -> Trusted {
        Trusted {
            workflow: workflow.into(),
            at,
            ..Trusted::crag()
        }
    }

    #[cfg(test)]
    pub(crate) fn of(authority: p384::VerifyingKey, log: Vec<u8>, like: &Trusted) -> Trusted {
        let key = point_of(Der(&log)).unwrap();
        Trusted {
            authority,
            log: (log, key),
            ..like.clone()
        }
    }
}

/// What a good signature says of the release it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// The tag it was built at, `v1.2.0`.
    pub tag: String,
    /// The commit it was built from.
    pub commit: String,
}

/// Why it opens nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("its signature is not one this crag can read")]
    Malformed,
    #[error("its certificate is not by the authority this crag knows")]
    Authority,
    #[error("another workflow signed it")]
    Workflow,
    #[error("the signature is not of this file")]
    Signature,
    #[error("the public log does not vouch for it")]
    Log,
}

// The parts of a Sigstore bundle, version 0.3, that are read.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    verification_material: Material,
    message_signature: MessageSignature,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Material {
    certificate: Certificate,
    tlog_entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Certificate {
    raw_bytes: String,
}

#[derive(Deserialize)]
struct MessageSignature {
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    log_index: String,
    log_id: LogId,
    integrated_time: String,
    inclusion_promise: Promise,
    inclusion_proof: Proof,
    canonicalized_body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogId {
    key_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promise {
    signed_entry_timestamp: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Proof {
    log_index: String,
    hashes: Vec<String>,
    checkpoint: Checkpoint,
}

#[derive(Deserialize)]
struct Checkpoint {
    envelope: String,
}

/// Checks that the trusted workflow signed `text`, and says at which tag.
pub(crate) fn check(text: &[u8], bundle: &[u8], trusted: &Trusted) -> Result<Built, Error> {
    if bundle.len() > crate::LONGEST {
        return Err(Error::Malformed);
    }
    let b: Bundle = serde_json::from_slice(bundle).map_err(|_| Error::Malformed)?;
    let bytes = |text: &str| unbase64(text).map_err(|_| Error::Malformed);
    let certificate = bytes(&b.verification_material.certificate.raw_bytes)?;
    let tbs = signed_by(&certificate, &trusted.authority).ok_or(Error::Authority)?;
    let subject = Subject::read(tbs).ok_or(Error::Malformed)?;
    let built = subject.is_the(trusted).ok_or(Error::Workflow)?;
    let signature = bytes(&b.message_signature.signature)?;
    subject
        .key
        .verify_der(Message::external(text), &signature)
        .map_err(|_| Error::Signature)?;
    let [entry] = &b.verification_material.tlog_entries[..] else {
        return Err(Error::Malformed);
    };
    let of = Logged {
        text,
        signature: &b.message_signature.signature,
        certificate: &certificate,
        valid: subject.valid,
    };
    entry.vouches(&of, &trusted.log).ok_or(Error::Log)?;
    Ok(built)
}

/// The part of a certificate that is signed, if it is signed by `authority`.
fn signed_by<'a>(certificate: &'a [u8], authority: &p384::VerifyingKey) -> Option<Der<'a>> {
    let mut parts = Der(Der(certificate).only(der::SEQUENCE)?);
    let tbs = parts.any().filter(|e| e.tag == der::SEQUENCE)?;
    // ecdsa-with-SHA384.
    let mut algorithm = parts.inside(der::SEQUENCE)?;
    let is_known = algorithm.take(der::OID)? == [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3];
    let signature = der::bits(parts.take(der::BIT_STRING)?)?;
    (is_known && algorithm.is_empty() && parts.is_empty()).then_some(())?;
    authority
        .verify_der(Message::external(tbs.whole), signature)
        .ok()?;
    Some(Der(tbs.content))
}

/// The P-256 key in a SubjectPublicKeyInfo.
fn point_of(mut spki: Der) -> Option<p256::VerifyingKey> {
    let mut spki = spki.inside(der::SEQUENCE)?;
    let mut kind = spki.inside(der::SEQUENCE)?;
    // id-ecPublicKey, prime256v1.
    let is_ec = kind.take(der::OID)? == [0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
    let is_p256 = kind.take(der::OID)? == [0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
    (is_ec && is_p256).then_some(())?;
    p256::VerifyingKey::from_sec1(der::bits(spki.take(der::BIT_STRING)?)?).ok()
}

/// Whom a certificate is about.
struct Subject<'a> {
    key: p256::VerifyingKey,
    /// From when until when, in seconds since 1970.
    valid: (i64, i64),
    /// The extensions, by the bytes of their name.
    more: Vec<(&'a [u8], &'a [u8])>,
}

/// `1.3.6.1.4.1.57264.1`, under which Fulcio says what the workflow's own token said
/// ("Fulcio OIDs"). The number of each follows.
const FULCIO: &[u8] = &[0x2b, 6, 1, 4, 1, 0x83, 0xbf, 0x30, 1];
const ISSUER: u8 = 8;
const RUNNER: u8 = 11;
const COMMIT: u8 = 13;
const REPOSITORY: u8 = 15;
const OWNER: u8 = 17;

const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const CODE_SIGNING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 3];

impl<'a> Subject<'a> {
    fn read(mut tbs: Der<'a>) -> Option<Subject<'a>> {
        const VERSION: u8 = 0xa0;
        const EXTENSIONS: u8 = 0xa3;
        // The third version, which is the one with extensions.
        (Der(tbs.take(VERSION)?).only(der::INTEGER)? == [2]).then_some(())?;
        tbs.take(der::INTEGER)?;
        tbs.take(der::SEQUENCE)?;
        tbs.take(der::SEQUENCE)?;
        let mut valid = tbs.inside(der::SEQUENCE)?;
        let from = der::utc_time(valid.take(der::UTC_TIME)?)?;
        let until = der::utc_time(valid.take(der::UTC_TIME)?)?;
        tbs.take(der::SEQUENCE)?;
        let key = point_of(Der(tbs.any()?.whole))?;
        let mut all = Der(Der(tbs.take(EXTENSIONS)?).only(der::SEQUENCE)?);
        let mut more = Vec::new();
        while !all.is_empty() {
            let mut one = all.inside(der::SEQUENCE)?;
            let name = one.take(der::OID)?;
            let mut next = one.any()?;
            const BOOLEAN: u8 = 1;
            if next.tag == BOOLEAN {
                next = one.any()?;
            }
            (next.tag == der::OCTET_STRING && one.is_empty()).then_some(())?;
            // One that is there twice says two things.
            more.iter()
                .all(|(n, _)| *n != name)
                .then(|| more.push((name, next.content)))?;
        }
        tbs.is_empty().then_some(Subject {
            key,
            valid: (from, until),
            more,
        })
    }

    fn extension(&self, name: &[u8]) -> Option<&'a [u8]> {
        self.more
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, content)| *content)
    }

    /// What the workflow's token said under this number of Fulcio's.
    fn says(&self, number: u8) -> Option<&'a str> {
        let content = self.extension(&[FULCIO, &[number]].concat())?;
        std::str::from_utf8(Der(content).only(der::UTF8)?).ok()
    }

    /// The tag and commit, if this is the trusted workflow at the tag of a version.
    fn is_the(&self, trusted: &Trusted) -> Option<Built> {
        const URI: u8 = 0x86;
        let names = Der(self.extension(SUBJECT_ALT_NAME)?).only(der::SEQUENCE)?;
        let name = std::str::from_utf8(Der(names).only(URI)?).ok()?;
        let at = name.strip_prefix(&trusted.workflow)?;
        let tag = at.strip_prefix(trusted.at)?;
        let usage = Der(self.extension(EXTENDED_KEY_USAGE)?).only(der::SEQUENCE)?;
        let is_it = Der(usage).only(der::OID)? == CODE_SIGNING
            && self.says(ISSUER)? == "https://token.actions.githubusercontent.com"
            && self.says(RUNNER)? == "github-hosted"
            && self.says(REPOSITORY)? == trusted.repository
            && self.says(OWNER)? == trusted.owner;
        let commit = self.says(COMMIT)?;
        let is_commit = commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit());
        (is_it && is_commit).then(|| Built {
            tag: tag.to_string(),
            commit: commit.to_string(),
        })
    }
}

/// What the log has to have taken in.
struct Logged<'a> {
    text: &'a [u8],
    /// In base64, as the log has it too.
    signature: &'a str,
    certificate: &'a [u8],
    valid: (i64, i64),
}

impl Entry {
    fn vouches(&self, of: &Logged, log: &(Vec<u8>, p256::VerifyingKey)) -> Option<()> {
        let (log_der, log) = log;
        let id = sha256(Message::external(log_der));
        (unbase64(&self.log_id.key_id).ok()? == id).then_some(())?;
        let body = unbase64(&self.canonicalized_body).ok()?;
        is_about(&body, of)?;
        // The log's word for when it took it in, in the form it signs: RFC 8785, where
        // the names are in the order of the alphabet and nothing stands between.
        let time: i64 = self.integrated_time.parse().ok()?;
        let index: u64 = self.log_index.parse().ok()?;
        let said = format!(
            r#"{{"body":"{}","integratedTime":{time},"logID":"{}","logIndex":{index}}}"#,
            base64(&body),
            hex(&id),
        );
        let promise = unbase64(&self.inclusion_promise.signed_entry_timestamp).ok()?;
        log.verify_der(Message::external(said.as_bytes()), &promise)
            .ok()?;
        (of.valid.0..=of.valid.1).contains(&time).then_some(())?;
        // And it is in the tree, whose head the log signed.
        let tree = tree(&self.inclusion_proof.checkpoint.envelope, &id, log)?;
        let hash = |text: &String| -> Option<Hash> { unbase64(text).ok()?.try_into().ok() };
        let hashes: Vec<Hash> = self
            .inclusion_proof
            .hashes
            .iter()
            .map(hash)
            .collect::<Option<_>>()?;
        let index = self.inclusion_proof.log_index.parse().ok()?;
        verify_inclusion(&hashes, index, &body, &tree).ok()
    }
}

/// Whether an entry of the log (`hashedrekord`) is this signature of this file with this
/// certificate.
fn is_about(body: &[u8], of: &Logged) -> Option<()> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    let at = |path: &str| body.pointer(path).and_then(serde_json::Value::as_str);
    let pem = unbase64(at("/spec/signature/publicKey/content")?).ok()?;
    let pem = String::from_utf8(pem).ok()?;
    let inner: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let is_it = at("/kind")? == "hashedrekord"
        && at("/apiVersion")? == "0.0.1"
        && at("/spec/data/hash/algorithm")? == "sha256"
        && at("/spec/data/hash/value")? == crate::hex_sha256(of.text)
        && at("/spec/signature/content")? == of.signature
        && unbase64(&inner).ok()? == of.certificate;
    is_it.then_some(())
}

/// The tree in a checkpoint the log signed (C2SP `tlog-checkpoint`, with the log's own
/// ECDSA signature). Its name, the size, the root, an empty line, and the signatures.
fn tree(checkpoint: &str, log_id: &[u8; 32], log: &p256::VerifyingKey) -> Option<Tree> {
    let (text, signatures) = checkpoint.split_once("\n\n")?;
    let text = format!("{text}\n");
    let is_signed = signatures.lines().any(|line| {
        let signature = line
            .strip_prefix("\u{2014} ")
            .and_then(|line| line.split_once(' '))
            .and_then(|(_, signature)| unbase64(signature).ok());
        signature.is_some_and(|s| {
            s.split_first_chunk::<4>().is_some_and(|(id, s)| {
                id[..] == log_id[..4]
                    && log
                        .verify_der(Message::external(text.as_bytes()), s)
                        .is_ok()
            })
        })
    });
    is_signed.then_some(())?;
    let mut lines = text.lines().skip(1);
    Some(Tree {
        size: lines.next()?.parse().ok()?,
        root: unbase64(lines.next()?).ok()?.try_into().ok()?,
    })
}
