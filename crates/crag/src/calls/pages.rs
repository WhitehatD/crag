//! The pages of the project a call is made from: which one a question is about. How they
//! are kept is [`crag_core::pages`]; what is said of them [`crate::say::pages`].

use crate::standing::{is_ancestor_of, Standing};
use anyhow::Result;
use crag_core::pages::{self, Asks, Found, Place, Read, Readers};
use crag_core::store::open;
use crag_core::{keep, session};
use rusqlite::Connection;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Whose pages a session that stands here, in `cwd`, is given: those of the innermost
/// repository, or of the folder that is a project. None in a folder that only holds
/// projects, as long as it works in several of them, and none on another computer.
pub(crate) fn place(here: &Standing, cwd: Option<&Path>) -> Option<Place> {
    let is_in = here.chain.len() == 1 || cwd.is_none_or(|cwd| is_ancestor_of(here.root(), cwd));
    (is_in && !pages::is_far(here.root())).then(|| Place::at(here.root()))
}

/// What a session was given of pages before.
pub(crate) enum Had {
    /// What the ledger says of this session.
    Session(String),
    /// These, for one that no hook tells of ([`Found::quoted`]).
    These(Vec<i64>),
}

/// A prompt that the network reads on threads of its own, from the moment it is known.
pub(crate) struct Reading {
    prompt: String,
    read: Receiver<Option<Read>>,
}

fn processors() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Has the network begin with `prompt`, before the ledger is open and before anybody knows
/// whether the project has pages. None where there is one processor, or no such network.
pub(crate) fn read_ahead(crag_home: &Path, prompt: &str) -> Option<Reading> {
    if !cfg!(feature = "vectors") || prompt.trim().is_empty() || processors() < 2 {
        return None;
    }
    let (send, read) = channel();
    let (crag_home, text) = (crag_home.to_path_buf(), prompt.to_string());
    beside(move || {
        if !pages::are_off(&crag_home) {
            let _ = send.send(together(&text));
        }
    })?;
    Some(Reading {
        prompt: prompt.to_string(),
        read,
    })
}

/// How long one thread waits for the others that read a text with it. One that was put
/// aside by the system for so long is not coming in time.
const PUT_ASIDE: Duration = Duration::from_millis(100);

/// Has the network read `text` on a few threads, this one among them: on the laptop this was
/// made for one alone takes longer than finding the notes does. None when they did not
/// come together, and then whoever wants it reads it alone.
fn together(text: &str) -> Option<Read> {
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
fn beside(f: impl FnOnce() + Send + 'static) -> Option<()> {
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(f).ok().map(drop)
}

/// What pages are asked for with.
pub(crate) struct Ask {
    pub(crate) crag_home: PathBuf,
    pub(crate) place: Place,
    /// What was typed, or searched for, and nothing else.
    pub(crate) prompt: String,
    pub(crate) had: Had,
    pub(crate) ahead: Option<Reading>,
}

/// How long an answer waits for its pages once it has its notes: some twenty times as long
/// as they take on a laptop. A page can lie on a drive that is gone.
const WAITS: Duration = Duration::from_millis(if cfg!(test) { 30_000 } else { 400 });

/// Pages that are looked for while the notes are.
pub(crate) enum Looking {
    Beside(Receiver<Found>),
    /// There is one processor, or no second look at the ledger: they come after the notes.
    After(Ask),
}

/// Begins to look for the pages a question is about, beside whoever looks for its notes
/// in `conn`. Most of that is a network reading the question, which needs no ledger.
/// None where a person turned pages off.
pub(crate) fn begin(conn: &Connection, ask: Ask) -> Option<Looking> {
    if pages::are_off(&ask.crag_home) {
        return None;
    }
    let other = (processors() > 1).then(|| open::beside(conn)).flatten();
    let Some(other) = other else {
        return Some(Looking::After(ask));
    };
    let (send, answer) = channel();
    beside(move || {
        let _ = send.send(find(&other, &ask));
    })?;
    Some(Looking::Beside(answer))
}

impl Looking {
    /// What came of it, now that the notes are there. Nothing where it takes too long.
    pub(crate) fn end(self, conn: &Connection) -> Found {
        match self {
            Looking::Beside(answer) => answer.recv_timeout(WAITS).unwrap_or_default(),
            Looking::After(ask) => find(conn, &ask),
        }
    }
}

/// The pages `ask` is about. Nothing on any trouble, since a prompt is answered with the
/// notes all the same, and what made it is made anew. Reads.
fn find(conn: &Connection, ask: &Ask) -> Found {
    let look = || -> Result<Found> {
        let rules = keep::load(&ask.crag_home);
        let asks = Asks {
            place: &ask.place,
            rules: &rules,
            prompt: &ask.prompt,
            had: &|key| match &ask.had {
                Had::Session(id) => session::given::before(conn, id, &[key]).unwrap_or(false),
                Had::These(all) => all.contains(&key),
            },
            read: &|text| match &ask.ahead {
                Some(ahead) if ahead.prompt == text => ahead.read.recv().ok()?,
                // Its spelling was put right, or nobody began.
                _ => together(text),
            },
        };
        pages::find(conn, &asks)
    };
    let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(look));
    match found {
        Ok(Ok(found)) => found,
        Ok(Err(_)) | Err(_) => Found {
            look: true,
            ..Found::default()
        },
    }
}
