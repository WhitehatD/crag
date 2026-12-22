//! An export: one line for the core, then one for each entry.
//!
//! ```text
//! {"core":"<core id>","crag_core":2}
//! {"b":"<blinder>","h":"<header>","p":<payload>,"s":"<signature>"}
//! {"h":"<header>","s":"<signature>"}
//! ```
//!
//! The second form has its words, the third has lost them. `b`, `h` and `s`
//! are URL-safe base64 without padding, and `p` is the payload's own bytes, so
//! each line is canonical JSON with the payload as the one nested object. A
//! file ends every line with `\n` and has the entries in ascending order of
//! [`Place`](crate::Place), each once. There is therefore exactly one file for
//! a set of entries.

use crate::json::{self, Value};
use crate::{Body, Entry, Error, Id, FORMAT};
use crag_crypto::encoding::{base64url, unbase64url};

/// The length of a signature in base64.
const SIGNATURE: usize = 86;

/// The first line, without its newline. It names the core by id only, because
/// each machine may call it something else.
pub fn write_head(core: &Id) -> String {
    format!(r#"{{"core":"{core}","crag_core":{FORMAT}}}"#)
}

/// The core a first line names. [`Error::Format`] says which other version of
/// the format a file is in.
pub fn read_head(line: &str) -> Result<Id, Error> {
    const NO_CORE: Error = Error::Form("its first line does not name a core");
    let head = json::decode(line.as_bytes()).map_err(|_| NO_CORE)?;
    match (head.get("crag_core"), head.get("core")) {
        (Some(Value::Int(format)), _) if *format != u64::from(FORMAT) => {
            Err(Error::Format(*format))
        }
        (Some(Value::Int(_)), Some(Value::Str(core))) if head.len() == 2 => {
            core.parse().map_err(|_| NO_CORE)
        }
        _ => Err(NO_CORE),
    }
}

/// The line of an entry, without its newline.
pub fn write(e: &Entry) -> Vec<u8> {
    let header = base64url(&e.header);
    let signature = base64url(&e.signature);
    match &e.body {
        None => format!(r#"{{"h":"{header}","s":"{signature}"}}"#).into_bytes(),
        Some(body) => [
            br#"{"b":""#,
            base64url(&body.blinder).as_bytes(),
            br#"","h":""#,
            header.as_bytes(),
            br#"","p":"#,
            &body.payload,
            br#","s":""#,
            signature.as_bytes(),
            br#""}"#,
        ]
        .concat(),
    }
}

/// The entry a line holds. Refuses a line [`write()`] would not give for it:
/// another spelling of the same base64, an extra key, a space. Whether the
/// payload itself is canonical is for [`Entry::check`], which every entry goes
/// through next.
pub fn read(line: &[u8]) -> Result<Entry, Error> {
    let line = std::str::from_utf8(line).map_err(|_| Error::Form("its line is not UTF-8"))?;
    let parts = split(line).ok_or(Error::Form("its line has another form"))?;
    let body = match parts.words {
        None => None,
        Some((blinder, payload)) => Some(Body {
            blinder: unbase64url(blinder)?
                .try_into()
                .map_err(|_| Error::Form("its blinder is not 32 bytes"))?,
            payload: payload.as_bytes().to_vec(),
        }),
    };
    Ok(Entry {
        header: unbase64url(parts.header)?,
        signature: unbase64url(parts.signature)?
            .try_into()
            .map_err(|_| Error::Signature)?,
        body,
    })
}

struct Parts<'a> {
    /// The blinder and the payload.
    words: Option<(&'a str, &'a str)>,
    header: &'a str,
    signature: &'a str,
}

/// Takes a line apart at its fixed text. The signature has one length, so the
/// payload is whatever lies between the header and it, and is not looked into.
fn split(line: &str) -> Option<Parts<'_>> {
    let line = line.strip_suffix(r#""}"#)?;
    let (line, signature) = line.split_at_checked(line.len().checked_sub(SIGNATURE)?)?;
    let line = line.strip_suffix(r#","s":""#)?;
    if let Some(header) = line.strip_prefix(r#"{"h":""#) {
        return Some(Parts {
            words: None,
            header: header.strip_suffix('"')?,
            signature,
        });
    }
    let (blinder, line) = line.strip_prefix(r#"{"b":""#)?.split_once('"')?;
    let (header, line) = line.strip_prefix(r#","h":""#)?.split_once('"')?;
    Some(Parts {
        words: Some((blinder, line.strip_prefix(r#","p":"#)?)),
        header,
        signature,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(body: bool) -> Entry {
        Entry {
            header: (0..148).collect(),
            signature: std::array::from_fn(|i| 200 - i as u8),
            body: body.then(|| Body {
                blinder: [0xfb; 32],
                payload: br#"{"s":"\",\"s\":\""}"#.to_vec(),
            }),
        }
    }

    fn line(body: bool) -> String {
        String::from_utf8(write(&entry(body))).unwrap()
    }

    #[test]
    fn a_line_survives_the_round_trip() {
        for body in [true, false] {
            assert_eq!(read(line(body).as_bytes()), Ok(entry(body)));
        }
    }

    /// Changes every byte of a line to every other value. Whatever is still
    /// read is written back as it was read.
    #[test]
    fn nothing_has_two_lines() {
        for body in [true, false] {
            let mut line = write(&entry(body));
            for at in 0..line.len() {
                let was = line[at];
                for value in 0..=255 {
                    line[at] = value;
                    if let Ok(entry) = read(&line) {
                        assert_eq!(write(&entry), line);
                    }
                }
                line[at] = was;
            }
        }
    }

    #[test]
    fn a_line_in_another_form_is_refused() {
        let (whole, without) = (line(true), line(false));
        let changed = |line: &str, from: &str, to: &str| {
            assert!(line.contains(from), "{from}");
            line.replacen(from, to, 1)
        };
        let blinder = format!("{{\"b\":\"{}\",\"h\"", "A".repeat(43));
        for bad in [
            String::new(),
            "{}".into(),
            format!("{whole} "),
            format!("{whole}\n"),
            format!(" {whole}"),
            changed(&whole, "\"b\":", "\"b\": "),
            changed(&whole, ",\"h\"", ", \"h\""),
            changed(&whole, "\"h\":", "\"x\":"),
            changed(&whole, "{\"b\"", "{\"a\":1,\"b\""),
            changed(&without, "\"}", "\",\"z\":1}"),
            // The words without their blinder, and the blinder without words.
            changed(&without, ",\"s\"", ",\"p\":{},\"s\""),
            changed(&without, "{\"h\"", &blinder),
        ] {
            assert!(read(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_blinder_and_the_signature_have_one_length() {
        let whole = line(true);
        let blinder = base64url(&[0xfb; 32]);
        for size in [0, 31, 33] {
            let line = whole.replacen(&blinder, &base64url(&vec![0xfb; size]), 1);
            let err = read(line.as_bytes()).unwrap_err();
            assert_eq!(err, Error::Form("its blinder is not 32 bytes"));
        }
        let signature = base64url(&entry(true).signature);
        for size in [0, 63, 65] {
            let line = whole.replacen(&signature, &base64url(&vec![0; size]), 1);
            assert!(read(line.as_bytes()).is_err(), "{size}");
        }
    }

    #[test]
    fn the_first_line_names_the_core() {
        let core = Id([0xab; 32]);
        let head = write_head(&core);
        let hex = "ab".repeat(32);
        assert_eq!(head, format!(r#"{{"core":"{hex}","crag_core":2}}"#));
        assert_eq!(read_head(&head), Ok(core));
        for bad in [
            "",
            "{}",
            r#"{"crag_core":2}"#,
            &format!("{head}\n"),
            &head.replace(":2", ": 2"),
            &head.replace(":2", ":\"2\""),
            &head.replace(",\"crag_core\":2", ""),
            &head.replace("}", ",\"name\":\"x\"}"),
            &head.replace("ab\"", "\""),
            &head.replace("ab\"", "AB\""),
        ] {
            let err = read_head(bad).unwrap_err();
            assert_eq!(err, Error::Form("its first line does not name a core"));
        }
    }

    #[test]
    fn a_file_in_another_format_says_which() {
        for newer in [
            r#"{"core":"x","crag_core":3}"#,
            r#"{"cores":["x"],"crag_core":3}"#,
        ] {
            let err = read_head(newer).unwrap_err();
            assert_eq!(err, Error::Format(3));
            assert_eq!(
                err.to_string(),
                "an export in format 3; this crag reads format 2"
            );
        }
    }
}
