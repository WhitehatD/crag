//! The connections crag asks others through, open for as long as one question follows the
//! other.
//!
//! One that nobody uses is closed by the other side sooner or later, or by something in
//! between, and after a computer slept it is dead. ureq looks at a connection before it
//! takes it out of its store. When it finds one that was reset it fails the question, which
//! had nothing to do with it, and does not open another. So what was left alone for a
//! while is not used again.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// How long a connection may lie unused. A sync asks its questions within that. A test
/// closes its server and the next one gets the same port, so there it is no time at all.
const WARM: Duration = match cfg!(test) {
    true => Duration::ZERO,
    false => Duration::from_secs(2),
};

pub struct Warm {
    make: fn() -> ureq::Agent,
    /// By the clock on the wall, which goes on while the computer sleeps.
    last: Mutex<Option<(ureq::Agent, SystemTime)>>,
    warm: Duration,
}

impl Warm {
    pub const fn new(make: fn() -> ureq::Agent) -> Warm {
        Warm {
            make,
            last: Mutex::new(None),
            warm: WARM,
        }
    }

    /// What to ask the next question with.
    pub fn agent(&self) -> ureq::Agent {
        self.at(SystemTime::now())
    }

    fn at(&self, now: SystemTime) -> ureq::Agent {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let is_warm = |used: &SystemTime| {
            let idle = now.duration_since(*used);
            idle.is_ok_and(|idle| idle < self.warm)
        };
        let known = last.take().filter(|(_, used)| is_warm(used));
        let agent = known.map_or_else(self.make, |(agent, _)| agent);
        *last = Some((agent.clone(), now));
        agent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// A server that keeps its connection open behind the answer, and resets it when it is
    /// told to: it did not read all that was sent. Gives how many it had.
    fn resets(told: mpsc::Receiver<()>, had: mpsc::Sender<()>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                client.read_exact(&mut [0; 16]).unwrap();
                let reply = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok";
                client.write_all(reply).unwrap();
                had.send(()).unwrap();
                if told.recv().is_err() {
                    return;
                }
            }
        });
        url
    }

    #[test]
    fn a_connection_that_was_reset_meanwhile_fails_no_question() {
        let ((reset, told), (had, connections)) = (mpsc::channel(), mpsc::channel());
        let url = resets(told, had);
        let warm = Warm {
            warm: Duration::from_secs(2),
            ..Warm::new(ureq::Agent::new)
        };
        let start = SystemTime::now();
        let ask = |after: u64| {
            let agent = warm.at(start + Duration::from_secs(after));
            agent.get(&url).call().unwrap().into_string().unwrap()
        };
        assert_eq!(ask(0), "ok");
        connections.recv().unwrap();
        reset.send(()).unwrap();
        // It has to arrive.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(ask(60), "ok");
        connections.recv().unwrap();
    }

    #[test]
    fn one_question_after_the_other_goes_through_one_store() {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let warm = Warm {
            warm: Duration::from_secs(2),
            ..Warm::new(|| {
                MADE.fetch_add(1, Ordering::Relaxed);
                ureq::Agent::new()
            })
        };
        let start = SystemTime::now();
        // Two seconds after the last one, and not after the first. A clock that was set back
        // does not say how long it was.
        for (after, made) in [(0, 1), (1500, 1), (3000, 1), (5000, 2), (4000, 3)] {
            warm.at(start + Duration::from_millis(after));
            assert_eq!(MADE.load(Ordering::Relaxed), made, "after {after} ms");
        }
    }
}
