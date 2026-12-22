//! What the test files share: the exports, and a reader of whole files.

use crag_crypto::encoding::unhex;
use crag_record::{line, Entry, Error, Kind, Place};
use serde_json::Value;

pub const SAMPLE: &[u8] = include_bytes!("../vectors/sample.jsonl");

/// An export with one thing wrong.
pub struct Refused {
    pub case: String,
    pub file: Vec<u8>,
    /// The line at fault, counted from 1, and what is wrong with it.
    pub why: (usize, String),
}

pub fn refused() -> Vec<Refused> {
    let refused: Value = serde_json::from_str(include_str!("../vectors/refused.json")).unwrap();
    let text = |case: &Value, field: &str| case[field].as_str().unwrap().to_string();
    let cases = refused["cases"].as_array().unwrap().iter().map(|case| {
        let mut file = text(case, "file").into_bytes();
        if let Some(at) = case["at"].as_array() {
            let byte = unhex(at[0].as_str().unwrap()).unwrap();
            let stands_for = byte.repeat(at[1].as_u64().unwrap() as usize);
            let place = file.iter().position(|b| *b == b'@').unwrap();
            file.splice(place..=place, stands_for);
        }
        Refused {
            case: text(case, "case"),
            file,
            why: (case["line"].as_u64().unwrap() as usize, text(case, "why")),
        }
    });
    cases.collect()
}

/// [`read`] for somebody who has nothing else of the core: without its first
/// entry nothing of it can count.
pub fn read_alone(file: &[u8]) -> Result<Vec<(Place, Entry)>, (usize, String)> {
    let entries = read(file)?;
    match entries.first() {
        Some((_, first)) if first.header[1] == Kind::Genesis as u8 => Ok(entries),
        _ => Err((2, "the first entry of the core is missing".into())),
    }
}

/// Reads a whole export: the core, and each entry with its place. `Err` has
/// the number of the line that is refused and why.
pub fn read(file: &[u8]) -> Result<Vec<(Place, Entry)>, (usize, String)> {
    let first = || (1, "not a crag core, format 2".to_string());
    let mut lines = file.split(|b| *b == b'\n');
    let head = lines.next().and_then(|head| std::str::from_utf8(head).ok());
    // What follows the end of the last line.
    let rest = lines.next_back().ok_or_else(first)?;
    let core = head.and_then(|head| line::read_head(head).ok());
    let core = core.ok_or_else(first)?;
    let mut entries: Vec<(Place, Entry)> = Vec::new();
    for (number, line) in (2..).zip(lines) {
        let checked = line::read(line).and_then(|e| Ok((e.check(&core)?, e)));
        let ((id, header), entry) = checked.map_err(|e| (number, program_says(&e).to_string()))?;
        let height = header.height;
        let place = Place { height, id };
        if entries.last().is_some_and(|(last, _)| *last >= place) {
            return Err((number, "the lines are not in order".into()));
        }
        entries.push((place, entry));
    }
    if !rest.is_empty() {
        let why = "the file ends in the middle of it";
        return Err((entries.len() + 2, why.into()));
    }
    Ok(entries)
}

/// What the program that checks a core without crag says where crag-record
/// gives this error.
fn program_says(e: &Error) -> &'static str {
    match e {
        Error::Form("its line has another form") => "not an entry",
        Error::Form("its line is not UTF-8") => "the line is not canonical",
        Error::Form("its words are not canonical JSON") => "the line is not canonical",
        Error::Crypto(crag_crypto::Error::Encoding(_)) => "the line is not canonical",
        Error::Form("its header is malformed") => "not a version 2 header",
        Error::Form("its time is out of range") => "its time is out of range",
        Error::Crypto(crag_crypto::Error::Key(_)) => "the signature does not verify",
        Error::Signature => "the signature does not verify",
        Error::Core => "an entry of another core",
        Error::Form("its height is not one its kind has") => "its height is not one its kind has",
        Error::Missing => "its words are missing",
        Error::TooLong(..) => "its words are too long",
        Error::Form("its blinder is not 32 bytes") => "the words are not the ones signed",
        Error::Words => "the words are not the ones signed",
        other => panic!("{other:?} has no text in the program"),
    }
}
