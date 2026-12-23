//! How crag finds a note. Bytes in, bytes out.
//!
//! A note is read once, when it is saved, and becomes a [`Doc`]: the numbers of
//! its words, and the word pieces a question about it would use, each with a
//! weight. The [`Encoder`], a network of 2.5 MB inside the program, says which
//! pieces those are. A question is only looked up; no network runs then.
//!
//! ```
//! use crag_find::{rank, Ask, Doc, Encoder, Index, Note};
//!
//! let encoder = Encoder::open();
//! let note = |number, headline, body| {
//!     let n = Note { number, saved_at: 1_790_000_000, headline, body, ..Default::default() };
//!     Doc::of(&n, Some(&encoder)).to_bytes()
//! };
//! let notes = [
//!     note(1, "Backups run at night", "The database is copied to the second disk at 03:00."),
//!     note(2, "The kitchen is blue", "We painted the kitchen walls blue in spring."),
//! ];
//! let new: Vec<&[u8]> = notes.iter().map(Vec::as_slice).collect();
//! let ask = Ask { prompt: "when is our data saved?", now: 1_790_100_000, ..Default::default() };
//! let mut found = rank(&ask, &Index { parts: &[], new: &new }, |_, _, _| Ok::<(), ()>(())).unwrap();
//! assert_eq!(found.next().unwrap().0, 1);
//! ```
//!
//! Notes that have been read wait as they are; many of them together become a
//! part ([`lists::part`]): the facts of each note in one block, and for every
//! word and piece the list of the notes it is in. Where these bytes are kept,
//! which notes still stand and what a project is called are the caller's
//! matters.
//!
//! The same notes and the same question give the same bytes and the same order
//! on every processor. Sums are made in one fixed order, no multiplication is
//! fused with an addition, and logarithms and the like are the ones in
//! `maths.rs`, never the system's. Nothing here opens a file, reads a clock or
//! the environment, or starts a thread, so the crate runs wherever Rust does,
//! `wasm32-unknown-unknown` included.

pub mod bridge;
mod encoder;
pub mod lists;
pub mod maths;
mod note;
pub mod pages;
pub mod passages;
mod rank;
mod replaced;
pub mod sentences;
pub mod unasked;
#[cfg(feature = "vectors")]
pub mod vectors;
pub mod when;
pub mod wordpiece;
pub mod words;

pub use encoder::{Encoder, HEAVIEST, LONGEST};
pub use lists::Doc;
pub use note::{pieces_of, Note};
pub use rank::{
    best, rank, rank_near, signs, Ask, Found, Index, Near, Ranked, Shown, Weights, AHEAD, DATED,
    FOLLOWED, SIGNS, TOGETHER, WEIGHTS,
};
