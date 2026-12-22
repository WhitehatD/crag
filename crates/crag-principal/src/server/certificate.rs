//! Checking a workload's SPIFFE certificate: the X.509-SVID specification,
//! section 5, and a signature that shows the workload has the key.

use super::x509::{self, Profile, CRL_SIGN, DIGITAL_SIGNATURE, KEY_CERT_SIGN};
use super::{at, since_1970, Algorithm, Error, Organisation, Verified, Verifier};
use crate::{evidence_digest, CertificateLogin, Method, PublicKey};
use crag_crypto::encoding::unbase64;
use rustls_pki_types::CertificateDer;
use serde_json::Map;
use std::time::SystemTime;

/// The most bytes of certificates in one login. A path has a few, of 1 to 2
/// KiB each.
const MAX_CERTIFICATES: usize = 16 << 10;

impl Verifier {
    /// Checks the certificate of a workload in a SPIFFE trust domain that the
    /// organisation trusts, and uses up the challenge. It fetches the trust
    /// domain's bundle, so it blocks as [`verify`](Self::verify) does.
    ///
    /// The certificate passes when all of this is true:
    ///
    /// - It names one URI, a SPIFFE ID in a trust domain the organisation
    ///   trusts, and meets what the settings `require` of its `sub`.
    /// - It is not a CA's, and its key is for signatures and not for
    ///   certificates or revocation lists.
    /// - Its key made the signature, over a challenge from here, this
    ///   server's own URL and the certificate.
    /// - One of the trust domain's authorities issued it, directly or through
    ///   the certificates sent with it, by the rules of RFC 5280, and all of
    ///   them are good now. Clocks are given no leeway.
    pub fn verify_certificate(
        &self,
        organisation: &Organisation,
        login: &CertificateLogin,
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let now = since_1970(now);
        let bad = |why: &str| Error::Certificate(why.into());

        let length: usize = login.certificates.iter().map(String::len).sum();
        if length > MAX_CERTIFICATES / 3 * 4 {
            return Err(bad("there are more than 16 KiB of them"));
        }
        let der = |text: &String| unbase64(text).ok().map(CertificateDer::from);
        let certificates: Option<Vec<_>> = login.certificates.iter().map(der).collect();
        let certificates = certificates.ok_or_else(|| bad("it is not base64"))?;
        let (own, intermediates) = certificates
            .split_first()
            .ok_or_else(|| bad("there is none"))?;
        let profile = Profile::read(own).ok_or_else(|| bad("it cannot be read"))?;

        // Sections 2 and 5.2.
        let [id] = &profile.uris[..] else {
            return Err(bad("it does not have exactly one URI"));
        };
        let trusted = organisation.trust_domain_of(id)?;
        let usage = profile.key_usage.unwrap_or(0);
        if profile.is_ca || usage & (KEY_CERT_SIGN | CRL_SIGN) != 0 {
            return Err(bad("it is an authority's and not a workload's"));
        }
        if usage & DIGITAL_SIGNATURE == 0 {
            return Err(bad("its key is not for signatures"));
        }

        let answered = self.challenges.check(&login.challenge, now)?;
        let key = profile.key.ok_or(Error::Algorithm)?;
        let algorithm = match key {
            PublicKey::Ed25519(_) => Algorithm::EdDsa,
            PublicKey::P256(_) => Algorithm::Es256,
            PublicKey::P384(_) => Algorithm::Es384,
        };
        if !trusted.algorithms.contains(&algorithm) {
            return Err(Error::Algorithm);
        }
        let signed = CertificateLogin::signed(&self.audience, &login.challenge, own);
        if !key.verifies(&signed, &login.signature) {
            return Err(Error::Signature);
        }

        // Up to here anyone could have made the certificate for themselves.
        let issued = |authorities: &[x509::Authority]| {
            x509::check_path(own, intermediates, authorities, &trusted.algorithms, now)
        };
        self.issuer(trusted.id, now).keys.check(
            now,
            |keys| issued(&keys.authorities),
            || trusted.fetch_keys(&*self.fetch),
        )?;
        let claims = Map::from_iter([("sub".into(), id.as_str().into())]);
        trusted.check_required(&claims)?;
        let chain = trusted.chain(&claims, Method::X509Svid, evidence_digest(&signed))?;
        self.challenges.use_up(answered, now)?;
        let expires = (now + trusted.longest_lifetime).min(*profile.valid.end());
        Ok(Verified {
            chain,
            expires_at: at(expires),
        })
    }
}
