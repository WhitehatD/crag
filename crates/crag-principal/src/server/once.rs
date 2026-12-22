//! What works once: used tokens, and the challenges a client signs.

use super::{lock, since_1970, Error, Verifier};
use crag_crypto::{encoding, hmac_sha256, hmac_sha256_verify, random, Domain, Secret};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

const CHALLENGE: Domain = Domain::new("crag-principal/challenge/v1");

/// How long a challenge can be answered. It is as long as a proof for AWS may
/// be old, and long enough to touch a hardware key.
const ANSWER_WITHIN: i64 = 5 * 60;

/// The most that is remembered at a time: 6 MB. Only what passes every other
/// check is.
const MAX_USED: usize = 100_000;

/// What cannot be used again, and when each may be forgotten.
#[derive(Default)]
pub(super) struct Used(Mutex<HashMap<[u8; 32], i64>>);

impl Used {
    /// Refuses what was used before, and remembers the rest until `until`.
    pub fn once(&self, id: [u8; 32], until: i64, now: i64) -> Result<(), Error> {
        let mut used = lock(&self.0);
        used.retain(|_, until| *until > now);
        if used.contains_key(&id) {
            return Err(Error::Replayed);
        }
        // To forget one would let it be used twice.
        if used.len() >= MAX_USED {
            return Err(Error::Busy);
        }
        used.insert(id, until);
        Ok(())
    }
}

/// Makes challenges and knows its own. A challenge is the time, 16 random
/// bytes and a MAC of both, so nothing has to be kept for one that nobody
/// answers. The key is this process's: no challenge outlives it, and what was
/// used before a restart stays unusable after it.
pub(super) struct Challenges {
    key: Secret<[u8; 32]>,
    used: Used,
}

/// A challenge that was made here and is still good, if it was not used.
pub(super) struct Answered {
    id: [u8; 32],
    until: i64,
}

impl Challenges {
    pub fn new() -> Challenges {
        Challenges {
            key: random().expect("the system gives random bytes"),
            used: Used::default(),
        }
    }

    fn make(&self, now: i64) -> Result<String, Error> {
        let mut challenge = now.to_be_bytes().to_vec();
        challenge.extend(random::<16>()?.expose());
        let mac = hmac_sha256(self.key.expose(), CHALLENGE.over(&[&challenge]));
        challenge.extend(mac);
        Ok(encoding::base64url(&challenge))
    }

    /// Whether a challenge is one of these and not too old.
    pub fn check(&self, challenge: &str, now: i64) -> Result<Answered, Error> {
        let bytes = encoding::unbase64url(challenge).map_err(|_| Error::Challenge)?;
        let (made, mac) = bytes.split_at_checked(24).ok_or(Error::Challenge)?;
        hmac_sha256_verify(self.key.expose(), CHALLENGE.over(&[made]), mac)
            .map_err(|_| Error::Challenge)?;
        let (time, _) = made.split_first_chunk().ok_or(Error::Challenge)?;
        let made_at = i64::from_be_bytes(*time);
        let until = made_at + ANSWER_WITHIN;
        // From the future it is when the clock was set back.
        if now >= until || now < made_at - ANSWER_WITHIN {
            return Err(Error::Challenge);
        }
        let id = mac.try_into().map_err(|_| Error::Challenge)?;
        Ok(Answered { id, until })
    }

    /// Uses it up. This comes last, so a login that fails can be tried again.
    pub fn use_up(&self, answered: Answered, now: i64) -> Result<(), Error> {
        self.used.once(answered.id, answered.until, now)
    }
}

impl Verifier {
    /// A challenge for one login: an [`AwsLogin`](crate::AwsLogin), a
    /// [`CertificateLogin`](crate::CertificateLogin) or a
    /// [`DeviceLogin`](crate::DeviceLogin). Anyone may ask for one. It is good
    /// for five minutes, at this [`Verifier`] alone.
    pub fn challenge(&self, now: SystemTime) -> Result<String, Error> {
        self.challenges.make(since_1970(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn a_challenge_is_good_for_five_minutes_and_once() {
        let here = Challenges::new();
        let challenge = here.make(NOW).unwrap();
        assert_ne!(challenge, here.make(NOW).unwrap());
        for (after, good) in [(0, true), (299, true), (300, false), (-300, true)] {
            let checked = here.check(&challenge, NOW + after);
            assert_eq!(checked.is_ok(), good, "{after}");
        }
        assert!(here.check(&challenge, NOW - 301).is_err());

        let use_up = |now| here.use_up(here.check(&challenge, now).unwrap(), now);
        assert_eq!(use_up(NOW), Ok(()));
        // Until the last second in which it could be answered.
        assert_eq!(use_up(NOW + 299), Err(Error::Replayed));
    }

    #[test]
    fn a_challenge_that_was_not_made_here_is_refused() {
        let here = Challenges::new();
        let check = |challenge: &str| here.check(challenge, NOW).map(|_| ());
        let good = here.make(NOW).unwrap();
        assert_eq!(check(&good), Ok(()));
        assert_eq!(good.len(), 75);

        let elsewhere = Challenges::new().make(NOW).unwrap();
        for bad in [&elsewhere, "", "AAAA", &good[..74], &format!("{good}=")] {
            assert_eq!(check(bad), Err(Error::Challenge), "{bad}");
        }
        for i in 0..good.len() {
            let mut bad = good.clone().into_bytes();
            bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
            let bad = String::from_utf8(bad).unwrap();
            assert_eq!(check(&bad), Err(Error::Challenge), "{i}");
        }
    }

    #[test]
    fn a_full_memory_refuses_and_never_forgets() {
        let used = Used::default();
        let id = |i: usize| {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&i.to_be_bytes());
            id
        };
        let all = (0..MAX_USED).map(|i| (id(i), NOW + 10));
        lock(&used.0).extend(all);
        assert_eq!(used.once(id(MAX_USED), NOW + 10, NOW), Err(Error::Busy));
        assert_eq!(used.once(id(0), NOW + 10, NOW), Err(Error::Replayed));
        assert_eq!(used.once(id(0), NOW + 20, NOW + 10), Ok(()));
        assert_eq!(lock(&used.0).len(), 1);
    }
}
