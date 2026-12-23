//! A prompt that the network reads while everything else is looked up. The pages of the
//! project and the notes are both held against what comes of it, so it is read once for
//! both.

use crag_core::pages::{Read, Readers};
use std::cell::Cell;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How far the reading of a text is.
enum Stage {
    /// Nobody began, or whoever did gave up: the first who needs it reads it.
    Open,
    Begun,
    Done(Box<Read>),
}

/// A text that is read once, for whoever has a copy of this.
#[derive(Clone)]
pub(crate) struct Reading {
    text: Arc<str>,
    stage: Arc<(Mutex<Stage>, Condvar)>,
}

impl std::fmt::Debug for Reading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

pub(crate) fn processors() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// How long one thread waits for the others that read a text with it, and somebody who
/// needs what they read for all of them. One that was put aside by the system for so long is
/// not coming in time.
const PUT_ASIDE: Duration = Duration::from_millis(100);

impl Reading {
    /// Has the network begin with `text`, before the ledger is open and before anybody knows
    /// what it is needed for. Where there is one processor it is read once somebody asks.
    /// None in a program without the network, and for a text that says nothing.
    pub(crate) fn begin(text: &str) -> Option<Reading> {
        if !cfg!(feature = "vectors") || text.trim().is_empty() {
            return None;
        }
        let reading = Reading {
            text: text.into(),
            stage: Arc::new((Mutex::new(Stage::Open), Condvar::new())),
        };
        if processors() > 1 {
            reading.set(Stage::Begun);
            let on_its_own = reading.clone();
            let begun = beside(move || {
                // Also where the reading panics, or somebody would wait for it.
                let done = Done(&on_its_own);
                let read = together(&on_its_own.text);
                done.0
                    .set(read.map_or(Stage::Open, |read| Stage::Done(read.into())));
            });
            if begun.is_none() {
                reading.set(Stage::Open);
            }
        }
        Some(reading)
    }

    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, stage: Stage) {
        *self.stage() = stage;
        self.stage.1.notify_all();
    }

    /// Whether it is `text` that is read.
    pub(crate) fn is_of(&self, text: &str) -> bool {
        *self.text == *text
    }

    /// What came of it, once it is there. Read here where nobody did, or did not in time.
    pub(crate) fn get(&self) -> Read {
        let is_begun = |stage: &mut Stage| matches!(stage, Stage::Begun);
        let waited = self
            .stage
            .1
            .wait_timeout_while(self.stage(), PUT_ASIDE, is_begun);
        let (mut stage, _) = waited.unwrap_or_else(PoisonError::into_inner);
        if let Stage::Done(read) = &*stage {
            return Read::clone(read);
        }
        // Whoever else needs it waits for this.
        let read = Read::of(&self.text);
        *stage = Stage::Done(read.clone().into());
        read
    }
}

/// Lets nobody wait any more when the thread that reads ends, however it ends.
struct Done<'r>(&'r Reading);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        let mut stage = self.0.stage();
        if matches!(*stage, Stage::Begun) {
            *stage = Stage::Open;
        }
        self.0.stage.1.notify_all();
    }
}

/// Has the network read `text` on a few threads, this one among them: on the laptop this was
/// made for one alone takes longer than finding the notes does. None when they did not
/// come together, and then whoever wants it reads it alone.
pub(crate) fn together(text: &str) -> Option<Read> {
    // The notes are being looked for on two others.
    let hands = match processors() {
        0..=3 => 1,
        4..=7 => 2,
        _ => 3,
    };
    let readers = Arc::new(Readers::new(text, hands));
    for me in 1..hands {
        let readers = readers.clone();
        beside(move || drop(readers.read(me, &wait_a_little())))?;
    }
    readers.read(0, &wait_a_little())
}

/// What a thread does while the others finish their part, which takes them some
/// millionths of a second: it looks again at once, then lets others have its processor,
/// and gives up after [`PUT_ASIDE`].
fn wait_a_little() -> impl Fn(u32) -> bool {
    let since = Cell::new(Instant::now());
    move |times| {
        if times == 0 {
            since.set(Instant::now());
        }
        if times < 5_000 {
            std::hint::spin_loop();
            return true;
        }
        std::thread::yield_now();
        since.get().elapsed() < PUT_ASIDE
    }
}

/// Runs `f` on a thread that nobody waits for. None where there can be none.
pub(crate) fn beside(f: impl FnOnce() + Send + 'static) -> Option<()> {
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(f).ok().map(drop)
}

#[cfg(all(test, feature = "vectors"))]
mod tests {
    use super::*;

    #[test]
    fn whoever_asks_gets_what_reading_it_alone_gives_and_it_is_read_once() {
        let text = "on which port does the kettle listen?";
        let reading = Reading::begin(text).unwrap();
        assert!(reading.is_of(text) && !reading.is_of("the kettle"));
        let copy = reading.clone();
        let other = std::thread::spawn(move || copy.get());
        assert_eq!(reading.get(), Read::of(text));
        assert_eq!(other.join().unwrap(), reading.get());
        assert!(matches!(*reading.stage(), Stage::Done(_)));
        assert!(Reading::begin(" \n").is_none());
    }

    #[test]
    fn a_reading_that_came_to_nothing_is_made_up_for() {
        let reading = Reading {
            text: "the kettle".into(),
            stage: Arc::new((Mutex::new(Stage::Begun), Condvar::new())),
        };
        let on_its_own = reading.clone();
        let failed = std::thread::spawn(move || {
            let _done = Done(&on_its_own);
            panic!("as asked");
        });
        assert_eq!(reading.get(), Read::of("the kettle"));
        assert!(failed.join().is_err());
    }
}
