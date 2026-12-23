//! The same pages on every processor: what each is kept as, both networks
//! included, the shelf of all of them, and the bits of how sure each found one
//! is. The golden files were written on one processor; with and without the
//! network that reads pages they differ.
//!
//! After a change that is meant to change them, write both again:
//!
//! ```text
//! cargo test -p crag-find --test golden_pages -- --ignored
//! cargo test -p crag-find --test golden_pages --no-default-features -- --ignored
//! ```

use crag_find::pages::{shelf, Page, Reader, Shelf, Text};
use crag_find::Encoder;
use std::fmt::Write;

/// As in `golden.rs`: a paragraph each, a headline and what it says.
const TEXTS: &str = include_str!("texts.txt");
#[cfg(feature = "vectors")]
const GOLDEN: (&str, &str) = ("pages.txt", include_str!("pages.txt"));
#[cfg(not(feature = "vectors"))]
const GOLDEN: (&str, &str) = ("pages-small.txt", include_str!("pages-small.txt"));

const ASKED: [&str; 6] = [
    "what does the white rabbit take out of its pocket?",
    "who may make laws in the United States",
    "which port is the kettel database on now?",
    "Wo wohnt der Detektiv, und wer ist sein Freund?",
    "Welche rechten hebben alle mensen?",
    "the of and",
];

/// FNV-1a of 64 bits: short enough to read, long enough to tell.
fn sum(bytes: &[u8]) -> u64 {
    let step = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, step)
}

fn said() -> String {
    let (mut out, reader) = (String::new(), Reader::new(Encoder::open()));
    let entries: Vec<Vec<u8>> = TEXTS
        .split("\n\n")
        .zip(1..)
        .map(|(t, number)| {
            let file = format!("# {}\n", t.trim().replacen('\n', "\n\n", 1));
            let page = Page {
                number,
                path: &format!("docs/text-{number}.md"),
                text: &Text::of(&file),
                changed: u64::from(number),
            };
            let e = reader.entry(&page);
            writeln!(out, "page {number}: {} bytes, {:016x}", e.len(), sum(&e)).unwrap();
            e
        })
        .collect();
    let bytes = shelf(entries.iter().map(Vec::as_slice));
    writeln!(out, "shelf: {} bytes, {:016x}", bytes.len(), sum(&bytes)).unwrap();
    let shelf = Shelf::open(&bytes).unwrap();
    for asked in ASKED {
        write!(out, "{asked}").unwrap();
        for f in shelf.find(asked, 3) {
            write!(out, " | {} {:08x}", f.number, f.sure.to_bits()).unwrap();
        }
        out.push('\n');
    }
    out
}

#[test]
fn every_processor_gives_the_same_pages() {
    let got = said();
    // By line, so that a difference says where it is.
    for (got, want) in got.lines().zip(GOLDEN.1.lines()) {
        assert_eq!(got, want);
    }
    assert_eq!(got.lines().count(), GOLDEN.1.lines().count());
}

#[test]
#[ignore = "writes the golden file"]
#[allow(clippy::disallowed_methods)]
fn write_it_again() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/");
    std::fs::write(format!("{path}{}", GOLDEN.0), said()).unwrap();
}
