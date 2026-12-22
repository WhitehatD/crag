//! Certificates, as far as SPIFFE needs them.
//!
//! webpki finds the path to an authority and checks it by RFC 5280, with the
//! signatures left to `crag-crypto`. It ignores key usage and does not say
//! what else is in a certificate, so [`Profile`] reads that.

use super::token::Algorithm;
use super::Error;
use crate::PublicKey;
use crag_crypto::{ed25519, p256, p384, rsa, Message};
use rustls_pki_types::{
    alg_id, AlgorithmIdentifier, CertificateDer, InvalidSignature, SignatureVerificationAlgorithm,
    TrustAnchor, UnixTime,
};
use std::ops::RangeInclusive;
use std::time::Duration;

/// Reads DER one element at a time: definite lengths in their shortest form,
/// up to the 64 KiB that webpki reads.
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let [tag, first, rest @ ..] = self.0 else {
            return None;
        };
        let (length, rest) = match (first, rest) {
            (0..=0x7f, rest) => (usize::from(*first), rest),
            (0x81, [a @ 0x80..=0xff, rest @ ..]) => (usize::from(*a), rest),
            (0x82, [a @ 1..=0xff, b, rest @ ..]) => (usize::from(*a) << 8 | usize::from(*b), rest),
            _ => return None,
        };
        let (value, rest) = rest.split_at_checked(length)?;
        self.0 = rest;
        Some((*tag, value))
    }

    /// The next element, which has to have this tag.
    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.next().filter(|(t, _)| *t == tag).map(|(_, v)| v)
    }

    /// The next element when it has this tag. Any other stays.
    fn take(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.0.first().filter(|t| **t == tag)?;
        self.expect(tag)
    }
}

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
/// `[0]` around the version, `[3]` around the extensions.
const VERSION: u8 = 0xa0;
const EXTENSIONS: u8 = 0xa3;
/// `[6]` in a list of names: `uniformResourceIdentifier`.
const URI: u8 = 0x86;

/// The bits of a key usage that are asked about (RFC 5280, section 4.2.1.3).
pub(super) const DIGITAL_SIGNATURE: u8 = 0x80;
pub(super) const KEY_CERT_SIGN: u8 = 0x04;
pub(super) const CRL_SIGN: u8 = 0x02;

/// What a certificate says about itself.
pub(super) struct Profile {
    /// The first and the last second in which it is good.
    pub valid: RangeInclusive<i64>,
    /// Its key, when it is one that can sign in here.
    pub key: Option<PublicKey>,
    pub is_ca: bool,
    /// The first eight bits. `None` when it does not limit its usage.
    pub key_usage: Option<u8>,
    /// Every URI among its alternative names.
    pub uris: Vec<String>,
}

impl Profile {
    /// `None` when it cannot be read. This is not strict: webpki reads the
    /// certificate as well, and refuses what is not in the one right form.
    pub fn read(certificate: &[u8]) -> Option<Profile> {
        let mut signed = Der(Der(Der(certificate).expect(SEQUENCE)?).expect(SEQUENCE)?);
        signed.expect(VERSION)?;
        signed.expect(INTEGER)?; // serial number
        signed.expect(SEQUENCE)?; // signature algorithm
        signed.expect(SEQUENCE)?; // issuer
        let mut validity = Der(signed.expect(SEQUENCE)?);
        signed.expect(SEQUENCE)?; // subject
        let mut key = Der(signed.expect(SEQUENCE)?);
        let (algorithm, key) = (key.expect(SEQUENCE)?, key.expect(BIT_STRING)?);
        let mut profile = Profile {
            valid: time(validity.next()?)?..=time(validity.next()?)?,
            // The first byte says how many bits at the end are not used.
            key: public_key(algorithm, key.strip_prefix(&[0])?),
            is_ca: false,
            key_usage: None,
            uris: Vec::new(),
        };
        let mut extensions = match signed.take(EXTENSIONS) {
            Some(extensions) => Der(Der(extensions).expect(SEQUENCE)?),
            None => Der(&[]),
        };
        while !extensions.0.is_empty() {
            let mut extension = Der(extensions.expect(SEQUENCE)?);
            let id = extension.expect(OID)?;
            extension.take(BOOLEAN); // critical
            let mut value = Der(extension.expect(OCTET_STRING)?);
            match id {
                // id-ce-keyUsage. Bits that are not there are not set.
                [0x55, 0x1d, 15] => {
                    let [_, usage @ ..] = value.expect(BIT_STRING)? else {
                        return None;
                    };
                    profile.key_usage = Some(usage.first().copied().unwrap_or(0));
                }
                // id-ce-subjectAltName
                [0x55, 0x1d, 17] => {
                    let mut names = Der(value.expect(SEQUENCE)?);
                    while !names.0.is_empty() {
                        if let (URI, name) = names.next()? {
                            profile.uris.push(String::from_utf8(name.to_vec()).ok()?);
                        }
                    }
                }
                // id-ce-basicConstraints
                [0x55, 0x1d, 19] => {
                    let is_ca = Der(value.expect(SEQUENCE)?).take(BOOLEAN);
                    profile.is_ca = is_ca.is_some_and(|value| value != [0]);
                }
                _ => {}
            }
        }
        Some(profile)
    }

    /// Whether it may sign certificates. RFC 5280, section 6.1.4, steps (k)
    /// and (n): it is a CA, and its key usage allows it if it has one.
    pub fn signs_certificates(&self) -> bool {
        let allowed = |usage| usage & KEY_CERT_SIGN != 0;
        self.is_ca && self.key_usage.is_none_or(allowed)
    }
}

/// RFC 5280, section 4.1.2.5: `YYMMDDHHMMSSZ`, where 50 is 1950, or
/// `YYYYMMDDHHMMSSZ`.
fn time((tag, text): (u8, &[u8])) -> Option<i64> {
    let digits = std::str::from_utf8(text.strip_suffix(b"Z")?).ok()?;
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let digits = match (tag, digits.len()) {
        (UTC_TIME, 12) if *digits < *"50" => format!("20{digits}"),
        (UTC_TIME, 12) => format!("19{digits}"),
        (GENERALIZED_TIME, 14) => digits.to_string(),
        _ => return None,
    };
    let two = |at: usize| digits[at..at + 2].parse::<u8>().ok();
    let year = digits[..4].parse().ok()?;
    let month = time::Month::try_from(two(4)?).ok()?;
    let day = time::Date::from_calendar_date(year, month, two(6)?).ok()?;
    let time = day.with_hms(two(8)?, two(10)?, two(12)?).ok()?;
    Some(time.assume_utc().unix_timestamp())
}

fn public_key(algorithm: &[u8], key: &[u8]) -> Option<PublicKey> {
    let is = |id: AlgorithmIdentifier| algorithm == id.as_ref();
    if is(alg_id::ECDSA_P256) {
        Some(PublicKey::P256(p256::VerifyingKey::from_sec1(key).ok()?))
    } else if is(alg_id::ECDSA_P384) {
        Some(PublicKey::P384(p384::VerifyingKey::from_sec1(key).ok()?))
    } else if is(alg_id::ED25519) {
        let key = ed25519::VerifyingKey::from_bytes(key.try_into().ok()?);
        Some(PublicKey::Ed25519(key.ok()?))
    } else {
        None
    }
}

/// A signature on a certificate, checked by `crag-crypto`.
#[derive(Debug)]
struct Signature {
    algorithm: Algorithm,
    key: AlgorithmIdentifier,
    signature: AlgorithmIdentifier,
    /// `None` when it does not verify.
    verify: fn(&[u8], Message<'_>, &[u8]) -> Option<()>,
}

impl SignatureVerificationAlgorithm for Signature {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        (self.verify)(public_key, Message::external(message), signature).ok_or(InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        self.key
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.signature
    }
}

/// The algorithms tokens may have, as certificates name them.
static SIGNATURES: [Signature; 4] = [
    Signature {
        algorithm: Algorithm::Es384,
        key: alg_id::ECDSA_P384,
        signature: alg_id::ECDSA_SHA384,
        verify: |key, message, signature| {
            let key = p384::VerifyingKey::from_sec1(key).ok()?;
            key.verify_der(message, signature).ok()
        },
    },
    Signature {
        algorithm: Algorithm::Es256,
        key: alg_id::ECDSA_P256,
        signature: alg_id::ECDSA_SHA256,
        verify: |key, message, signature| {
            let key = p256::VerifyingKey::from_sec1(key).ok()?;
            key.verify_der(message, signature).ok()
        },
    },
    Signature {
        algorithm: Algorithm::Rs256,
        key: alg_id::RSA_ENCRYPTION,
        signature: alg_id::RSA_PKCS1_SHA256,
        verify: |key, message, signature| {
            // RSAPublicKey (RFC 8017, appendix A.1.1): two integers, each with
            // a zero in front when it would read as negative.
            let mut key = Der(Der(key).expect(SEQUENCE)?);
            let (n, e) = (key.expect(INTEGER)?, key.expect(INTEGER)?);
            let n = n.strip_prefix(&[0]).unwrap_or(n);
            let key = rsa::VerifyingKey::from_components(n, e).ok()?;
            key.verify(message, signature).ok()
        },
    },
    Signature {
        algorithm: Algorithm::EdDsa,
        key: alg_id::ED25519,
        signature: alg_id::ED25519,
        verify: |key, message, signature| {
            let key = ed25519::VerifyingKey::from_bytes(key.try_into().ok()?).ok()?;
            key.verify(message, signature).ok()
        },
    },
];

/// The most bytes that are kept of an authority: its name, its key and its name
/// constraints. An RSA key of 8,192 bits takes half.
const MAX_AUTHORITY: usize = 2 << 10;

/// A certificate a trust domain's bundle names as one of its authorities.
#[derive(Debug, Clone)]
pub(super) struct Authority {
    anchor: TrustAnchor<'static>,
    valid: RangeInclusive<i64>,
}

impl Authority {
    /// `None` when it is no certificate, one that may not sign others
    /// (X.509-SVID, section 3.2), or one too large to keep.
    pub fn read(certificate: &[u8]) -> Option<Authority> {
        let profile = Profile::read(certificate)?;
        let certificate = CertificateDer::from(certificate);
        let anchor = webpki::anchor_from_trusted_cert(&certificate).ok()?;
        let constraints = anchor.name_constraints.as_ref().map_or(0, |c| c.len());
        let size = anchor.subject.len() + anchor.subject_public_key_info.len() + constraints;
        let is_one = profile.signs_certificates() && size <= MAX_AUTHORITY;
        is_one.then(|| Authority {
            anchor: anchor.to_owned(),
            valid: profile.valid,
        })
    }
}

/// Checks that one of the authorities issued a client's certificate, directly
/// or through the intermediates: RFC 5280, section 6.1, which X.509-SVID,
/// section 5.1, demands. All of it has to be good now.
pub(super) fn check_path(
    own: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    authorities: &[Authority],
    allowed: &[Algorithm],
    now: i64,
) -> Result<(), Error> {
    // webpki takes an authority as it is. One that has expired may still be in
    // a bundle that is written into the settings.
    let good = authorities.iter().filter(|a| a.valid.contains(&now));
    let anchors: Vec<TrustAnchor<'_>> = good.map(|a| a.anchor.clone()).collect();
    let allowed = |signature: &&Signature| allowed.contains(&signature.algorithm);
    let signatures: Vec<&dyn SignatureVerificationAlgorithm> = SIGNATURES
        .iter()
        .filter(allowed)
        .map(|signature| signature as _)
        .collect();
    let own = webpki::EndEntityCert::try_from(own).map_err(refusal)?;
    let intermediates_sign = |path: &webpki::VerifiedPath<'_>| {
        let mut path = path.intermediate_certificates();
        let signs = |der: &[u8]| Profile::read(der).is_some_and(|p| p.signs_certificates());
        match path.all(|intermediate| signs(&intermediate.der())) {
            true => Ok(()),
            false => Err(webpki::Error::EndEntityUsedAsCa),
        }
    };
    let now = UnixTime::since_unix_epoch(Duration::from_secs(now.max(0) as u64));
    own.verify_for_usage(
        &signatures,
        &anchors,
        intermediates,
        now,
        // X.509-SVID, section 4.4: when a certificate limits what it is for,
        // authenticating a client has to be part of that.
        webpki::KeyUsage::client_auth(),
        None,
        Some(&intermediates_sign),
    )
    .map(|_| ())
    .map_err(refusal)
}

fn refusal(error: webpki::Error) -> Error {
    use webpki::Error::*;
    match error {
        CertExpired { .. } => Error::Expired,
        CertNotValidYet { .. } => Error::NotYetValid,
        UnknownIssuer => Error::UnknownKey,
        InvalidSignatureForPublicKey => Error::Signature,
        UnsupportedSignatureAlgorithmContext(_)
        | UnsupportedSignatureAlgorithmForPublicKeyContext(_) => Error::Algorithm,
        // Names what is wrong, such as `NameConstraintViolation`.
        other => Error::Certificate(format!("{other:?}")),
    }
}

/// go-spiffe's own test certificates: what makes a certificate a leaf that may
/// sign in. The README says where they are from.
#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::unbase64;

    /// The certificates in a PEM file, in DER.
    fn pem(text: &str) -> Vec<Vec<u8>> {
        let after = text.split("-----BEGIN CERTIFICATE-----").skip(1);
        let inside = after.map(|t| t.split("-----END").next().unwrap());
        inside
            .map(|t| unbase64(&t.split_whitespace().collect::<String>()).unwrap())
            .collect()
    }

    macro_rules! go_spiffe {
        ($name:literal) => {
            pem(include_str!(concat!(
                "../../tests/vectors/go-spiffe/",
                $name,
                ".pem"
            )))
        };
    }

    #[test]
    fn a_certificate_is_read_as_go_spiffe_reads_it() {
        const ID: &str = "spiffe://example.org/workload-1";
        let read = |der: &[u8]| Profile::read(der).unwrap();

        let single = read(&go_spiffe!("good-leaf-only")[0]);
        assert!(!single.is_ca && !single.signs_certificates());
        assert_eq!(single.key_usage, Some(DIGITAL_SIGNATURE));
        assert_eq!(single.uris, [ID]);
        assert_eq!(single.key, None, "RSA");
        // Mar 30 19:00:37 2020 GMT to Mar 29 19:00:37 2025 GMT
        assert_eq!(single.valid, 1_585_594_837..=1_743_274_837);

        let chain = go_spiffe!("good-leaf-and-intermediate");
        let [leaf, issuer] = [read(&chain[0]), read(&chain[1])];
        assert!(matches!(leaf.key, Some(PublicKey::P256(_))));
        assert_eq!(leaf.uris, [ID]);
        // Digital signature, key encipherment and key agreement.
        assert_eq!(leaf.key_usage, Some(0xa8));
        assert!(issuer.signs_certificates());
        assert!(Authority::read(&chain[1]).is_some());
        assert!(Authority::read(&chain[0]).is_none());

        assert!(read(&go_spiffe!("wrong-leaf-ca-true")[0]).is_ca);
        assert!(read(&go_spiffe!("wrong-leaf-empty-id")[0]).uris.is_empty());
        for (certificates, usage) in [
            (
                go_spiffe!("wrong-leaf-cert-sign"),
                DIGITAL_SIGNATURE | KEY_CERT_SIGN,
            ),
            (
                go_spiffe!("wrong-leaf-crl-sign"),
                DIGITAL_SIGNATURE | CRL_SIGN,
            ),
            (
                go_spiffe!("wrong-leaf-no-digital-signature"),
                KEY_CERT_SIGN | CRL_SIGN,
            ),
        ] {
            assert_eq!(read(&certificates[0]).key_usage, Some(usage));
        }
        for certificates in [
            go_spiffe!("wrong-intermediate-no-ca"),
            go_spiffe!("wrong-intermediate-no-key-cert-sign"),
        ] {
            assert!(!read(&certificates[1]).signs_certificates());
        }
    }

    /// In this one file the leaf's issuer is there too.
    #[test]
    fn go_spiffes_path_is_good_while_it_lasts() {
        let chain = go_spiffe!("good-leaf-and-intermediate");
        let own = CertificateDer::from(chain[0].as_slice());
        let authorities = [Authority::read(&chain[1]).unwrap()];
        let check = |allowed: &[Algorithm], now| check_path(&own, &[], &authorities, allowed, now);
        // Mar 24 14:07:30 2020 GMT to Mar 24 15:07:40 2020 GMT
        for (now, result) in [
            (1_585_058_849, Err(Error::NotYetValid)),
            (1_585_058_850, Ok(())),
            (1_585_062_460, Ok(())),
            (1_585_062_461, Err(Error::Expired)),
        ] {
            assert_eq!(check(&[Algorithm::Es384], now), result, "{now}");
        }
        let other = check(&[Algorithm::Es256], 1_585_058_850);
        assert_eq!(other, Err(Error::Algorithm));
    }

    #[test]
    fn a_certificate_cut_short_is_none() {
        let good = &go_spiffe!("good-leaf-and-intermediate")[0];
        assert!(Profile::read(good).is_some());
        for end in 0..good.len() {
            assert!(Profile::read(&good[..end]).is_none(), "{end}");
        }
    }

    #[test]
    fn der_has_one_form_for_a_length() {
        let read = |bytes: &[u8]| Der(bytes).next().map(|(_, value)| value.len());
        assert_eq!(read(&[4, 1, 7]), Some(1));
        let long = |head: &[u8], length: usize| [head, &vec![7; length]].concat();
        assert_eq!(read(&long(&[4, 0x81, 0x80], 128)), Some(128));
        assert_eq!(read(&long(&[4, 0x82, 1, 0], 256)), Some(256));
        for bad in [
            long(&[4, 0x81, 0x7f], 127),
            long(&[4, 0x82, 0, 0xff], 255),
            long(&[4, 0x83, 0, 1, 0], 256),
            long(&[4, 0x80], 2),
            long(&[4, 2], 1),
            vec![4],
        ] {
            assert_eq!(read(&bad), None, "{:x?}", &bad[..bad.len().min(4)]);
        }
    }

    #[test]
    fn times_are_read_as_rfc_5280_writes_them() {
        for (tag, text, seconds) in [
            (UTC_TIME, "700101000000Z", Some(0)),
            (UTC_TIME, "491231235959Z", Some(2_524_607_999)),
            (UTC_TIME, "500101000000Z", Some(-631_152_000)),
            (GENERALIZED_TIME, "20500101000000Z", Some(2_524_608_000)),
            (GENERALIZED_TIME, "99991231235959Z", Some(253_402_300_799)),
            (UTC_TIME, "20500101000000Z", None),
            (GENERALIZED_TIME, "700101000000Z", None),
            (UTC_TIME, "7001010000Z", None),
            (UTC_TIME, "700101000000", None),
            (UTC_TIME, "700101000000+0100", None),
            (UTC_TIME, "701301000000Z", None),
            (UTC_TIME, "700230000000Z", None),
            (UTC_TIME, "7001010000+1Z", None),
        ] {
            assert_eq!(time((tag, text.as_bytes())), seconds, "{text}");
        }
    }
}
