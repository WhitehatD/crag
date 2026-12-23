//! How the calls of `crag serve` wait for a turn: a bounded queue, whose places
//! are futures, so that no worker that also drives the sockets is blocked.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

/// Why a request is not served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its queue is full.
    Full,
    /// Its turn did not come by its deadline.
    Late,
}

/// A bounded queue for a number of turns, first come first served.
pub(crate) struct Gate {
    turns: Arc<Semaphore>,
    waiting: AtomicUsize,
    most_waiting: usize,
}

/// A place in a [`Gate`]'s queue, given up on drop.
struct Place(Arc<Gate>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Gate {
    pub(crate) fn new(at_once: usize, most_waiting: usize) -> Arc<Gate> {
        Arc::new(Gate {
            turns: Arc::new(Semaphore::new(at_once)),
            waiting: AtomicUsize::new(0),
            most_waiting,
        })
    }

    fn place(self: &Arc<Self>) -> std::result::Result<Place, Refused> {
        let place = Place(self.clone());
        if self.waiting.fetch_add(1, Ordering::Relaxed) >= self.most_waiting {
            return Err(Refused::Full);
        }
        Ok(place)
    }

    async fn turn(&self) -> OwnedSemaphorePermit {
        let turn = self.turns.clone().acquire_owned().await;
        turn.expect("a gate is never closed")
    }

    pub(crate) async fn enter(
        self: &Arc<Self>,
        until: Instant,
    ) -> std::result::Result<OwnedSemaphorePermit, Refused> {
        if let Ok(turn) = self.turns.clone().try_acquire_owned() {
            return Ok(turn);
        }
        let _place = self.place()?;
        tokio::time::timeout_at(until, self.turn())
            .await
            .map_err(|_| Refused::Late)
    }
}
