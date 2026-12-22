//! A token or credentials that threads share until they expire.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How long an answer stands, counted from when it came.
const STANDS: Duration = Duration::from_secs(5);

/// A token or credentials that many threads use, kept until shortly before
/// they expire.
///
/// Threads that ask together wait for one answer, and a failure is an answer
/// too: it goes to everyone who waited for it, and to whoever asks in the next
/// 5 seconds. So nobody waits longer than one request for it takes, however
/// many threads there are and however dead the service is.
pub struct Kept<T, E>(Mutex<Inside<T, E>>);

struct Inside<T, E> {
    value: Option<(T, SystemTime)>,
    /// The last answer, when it was a failure.
    failed: Option<E>,
    /// When the last answer came.
    answered: Option<Instant>,
}

impl<T, E> Default for Inside<T, E> {
    fn default() -> Self {
        Inside {
            value: None,
            failed: None,
            answered: None,
        }
    }
}

impl<T, E> Default for Kept<T, E> {
    fn default() -> Self {
        Kept(Mutex::default())
    }
}

impl<T: Clone, E: Clone> Kept<T, E> {
    fn inside(&self) -> MutexGuard<'_, Inside<T, E>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The value in hand while it has more than `early` left, and else what
    /// `fetch` gives, with when that expires. What does not expire is not kept.
    /// When `fetch` fails, the value in hand serves until it does expire.
    ///
    /// `asked` is when the caller began to ask: `Instant::now()`, taken here
    /// and not before something else that can wait.
    pub fn get(
        &self,
        now: SystemTime,
        asked: Instant,
        early: Duration,
        fetch: impl FnOnce() -> Result<(T, Option<SystemTime>), E>,
    ) -> Result<T, E> {
        let mut inside = self.inside();
        let good_at = |value: &Option<(T, SystemTime)>, time: SystemTime| {
            let value = value.as_ref().filter(|(_, until)| *until > time);
            value.map(|(value, _)| value.clone())
        };
        let stands = inside.answered.is_some_and(|at| asked < at + STANDS);
        let least = if stands { Duration::ZERO } else { early };
        if let Some(value) = good_at(&inside.value, now + least) {
            return Ok(value);
        }
        if let Some(failed) = inside.failed.as_ref().filter(|_| stands) {
            return Err(failed.clone());
        }
        let fetched = fetch();
        inside.answered = Some(Instant::now());
        match fetched {
            Ok((value, until)) => {
                inside.value = until.map(|until| (value.clone(), until));
                inside.failed = None;
                Ok(value)
            }
            Err(e) => {
                inside.failed = Some(e.clone());
                good_at(&inside.value, now).ok_or(e)
            }
        }
    }

    /// Drops what is kept, for a value that turned out not to be good: the next
    /// call fetches another.
    pub fn clear(&self) {
        *self.inside() = Inside::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::UNIX_EPOCH;

    const MINUTE: Duration = Duration::from_secs(60);

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn threads_that_ask_together_share_one_answer_whatever_it_is() {
        // The second is a value that nobody would keep, with a second left.
        for answer in [Err("nobody answered"), Ok((7, Some(at(1))))] {
            let kept = Kept::default();
            let (waiting, fetched) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let ask = || {
                let asked = Instant::now();
                waiting.fetch_add(1, SeqCst);
                kept.get(at(0), asked, MINUTE, || {
                    fetched.fetch_add(1, SeqCst);
                    while waiting.load(SeqCst) < 8 {
                        std::thread::yield_now();
                    }
                    answer
                })
            };
            std::thread::scope(|threads| {
                let threads = [(); 8].map(|()| threads.spawn(ask));
                for thread in threads {
                    assert_eq!(thread.join().unwrap(), answer.map(|(value, _)| value));
                }
            });
            assert_eq!(fetched.into_inner(), 1);
        }
    }

    #[test]
    fn an_answer_stands_for_five_seconds() {
        let kept = Kept::<i32, &str>::default();
        let get = |asked, answer| kept.get(at(0), asked, MINUTE, || answer);
        let start = Instant::now();
        assert_eq!(get(start, Err("one")), Err("one"));
        assert_eq!(get(Instant::now(), Err("two")), Err("one"));
        assert_eq!(get(Instant::now() + STANDS, Err("two")), Err("two"));

        // The service is back. What does not expire is fetched each time.
        assert_eq!(get(Instant::now() + STANDS, Ok((7, None))), Ok(7));
        assert_eq!(get(Instant::now(), Ok((8, None))), Ok(8));
    }

    #[test]
    fn what_is_cleared_is_fetched_again() {
        let kept = Kept::<i32, &str>::default();
        let get = |value| kept.get(at(0), Instant::now(), MINUTE, || Ok((value, Some(at(100)))));
        assert_eq!(get(1), Ok(1));
        assert_eq!(get(2), Ok(1));
        kept.clear();
        assert_eq!(get(3), Ok(3));
    }
}
