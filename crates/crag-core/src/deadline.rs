//! When an answer is due. Whatever may take long (git, a transcript, a crowd
//! of writers) is given one, and stops where it is when the time has come: an
//! answer with less in it is an answer, one that comes too late is none.

use std::time::{Duration, Instant};

/// The moment something is due.
#[derive(Debug, Clone, Copy)]
pub struct Deadline(Option<Instant>);

impl Deadline {
    /// Due `wait` from now.
    pub fn within(wait: Duration) -> Self {
        Deadline(Instant::now().checked_add(wait))
    }

    /// Never due: work somebody asked for and waits for.
    pub fn never() -> Self {
        Deadline(None)
    }

    /// How long is left, nothing once it has passed.
    pub fn left(&self) -> Duration {
        self.0.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        })
    }

    pub fn passed(&self) -> bool {
        self.left().is_zero()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_passes_and_never_does_not() {
        assert!(Deadline::within(Duration::ZERO).passed());
        let soon = Deadline::within(Duration::from_secs(60));
        assert!(!soon.passed() && soon.left() <= Duration::from_secs(60));
        assert!(!Deadline::never().passed());
        assert!(!Deadline::within(Duration::MAX).passed());
    }
}
