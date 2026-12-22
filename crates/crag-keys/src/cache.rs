//! Data keys kept in memory for a short time.

use crate::{DataKey, Place};
use crag_crypto::{sha256, Domain};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const KEPT: Domain = Domain::new("crag-keys/kept/v1");

/// The most keys kept at once, about 2 MB. The oldest makes room.
const MOST: usize = 10_000;

/// Which data key: a hash of its place and of its wrapped form.
pub(crate) type Id = [u8; 32];

pub(crate) struct Cache {
    keep: Duration,
    inside: Mutex<Inside>,
}

#[derive(Default)]
struct Inside {
    keys: HashMap<Id, Arc<DataKey>>,
    /// When each was asked for, the earliest first. An id whose key is gone,
    /// or that was kept twice, only makes a key go early.
    order: BTreeSet<(Instant, Id)>,
}

impl Inside {
    fn drop_first(&mut self) {
        if let Some((_, id)) = self.order.pop_first() {
            self.keys.remove(&id);
        }
    }
}

impl Cache {
    pub fn new(keep: Duration) -> Cache {
        Cache {
            keep,
            inside: Mutex::default(),
        }
    }

    pub fn id(place: &Place<'_>, wrapped: &[u8]) -> Id {
        place.parts(|parts| sha256(KEPT.over(&[parts, &[wrapped]].concat())))
    }

    /// What is inside at `now`, without what has expired.
    fn at(&self, now: Instant) -> MutexGuard<'_, Inside> {
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        let expired = |at: &Instant| now.saturating_duration_since(*at) >= self.keep;
        while inside.order.first().is_some_and(|(at, _)| expired(at)) {
            inside.drop_first();
        }
        inside
    }

    pub fn get(&self, id: &Id, now: Instant) -> Option<Arc<DataKey>> {
        self.at(now).keys.get(id).cloned()
    }

    /// Keeps a key that was asked for at `now`.
    pub fn keep(&self, id: Id, key: DataKey, now: Instant) {
        if self.keep.is_zero() {
            return;
        }
        let mut inside = self.at(now);
        if inside.order.len() >= MOST {
            inside.drop_first();
        }
        inside.keys.insert(id, Arc::new(key));
        inside.order.insert((now, id));
    }

    pub fn forget(&self, id: &Id) {
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        inside.keys.remove(id);
    }

    pub fn drop_expired(&self, now: Instant) {
        drop(self.at(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn key(byte: u8) -> DataKey {
        DataKey::from_bytes(&[byte; 32]).unwrap()
    }

    fn count(cache: &Cache) -> (usize, usize) {
        let inside = cache.inside.lock().unwrap();
        (inside.keys.len(), inside.order.len())
    }

    #[test]
    fn a_key_goes_after_its_time_however_often_it_is_used() {
        let cache = Cache::new(MINUTE);
        let start = Instant::now();
        cache.keep([1; 32], key(1), start);
        cache.keep([2; 32], key(2), start + MINUTE / 2);
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            assert_eq!(cache.get(&[1; 32], now).unwrap().expose(), &[1; 32]);
        }
        assert!(cache.get(&[1; 32], start + MINUTE).is_none());
        assert_eq!(count(&cache), (1, 1));
        cache.drop_expired(start + MINUTE * 2);
        assert_eq!(count(&cache), (0, 0));
    }

    #[test]
    fn a_slow_answer_does_not_make_a_key_last_longer() {
        let cache = Cache::new(MINUTE);
        let start = Instant::now();
        // Asked for first, and answered last.
        cache.keep([2; 32], key(2), start + MINUTE / 2);
        cache.keep([1; 32], key(1), start);
        assert!(cache.get(&[1; 32], start + MINUTE).is_none());
        assert!(cache.get(&[2; 32], start + MINUTE).is_some());
    }

    #[test]
    fn nothing_is_kept_for_no_time_and_a_forgotten_key_is_gone() {
        let start = Instant::now();
        let cache = Cache::new(Duration::ZERO);
        cache.keep([1; 32], key(1), start);
        assert_eq!(count(&cache), (0, 0));

        let cache = Cache::new(MINUTE);
        cache.keep([1; 32], key(1), start);
        cache.forget(&[1; 32]);
        assert!(cache.get(&[1; 32], start).is_none());
        assert_eq!(count(&cache).0, 0);
    }

    #[test]
    fn the_oldest_makes_room() {
        let cache = Cache::new(MINUTE);
        let start = Instant::now();
        let id = |n: usize| {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&n.to_be_bytes());
            id
        };
        for n in 0..=MOST {
            cache.keep(id(n), key(1), start);
        }
        assert_eq!(count(&cache), (MOST, MOST));
        assert!(cache.get(&id(0), start).is_none());
        assert!(cache.get(&id(MOST), start).is_some());
    }

    #[test]
    fn an_id_is_of_the_place_and_the_wrapped_key() {
        let place = Place {
            core: "a",
            entry: "b",
            version: 1,
        };
        let ids = [
            Cache::id(&place, b"w"),
            Cache::id(&place, b"v"),
            Cache::id(
                &Place {
                    core: "ab",
                    ..place
                },
                b"w",
            ),
            Cache::id(
                &Place {
                    entry: "c",
                    ..place
                },
                b"w",
            ),
            Cache::id(
                &Place {
                    version: 2,
                    ..place
                },
                b"w",
            ),
        ];
        let different: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(different.len(), ids.len());
    }
}
