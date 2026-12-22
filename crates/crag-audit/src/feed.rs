//! The feed a log collector pulls: JSON Lines, a page at a time.

use crate::{Error, Event};
use crag_crypto::encoding::{base64url, unbase64url};
use std::fmt;
use std::str::FromStr;

/// How far a collector has read. The default is before the first event.
///
/// A collector gets it as text it does not look into, and gives it back to
/// read on. The text is the one crag.sh's own feed uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor(i64);

impl Cursor {
    /// The id of the last event that was read, or 0. What comes next are the
    /// events with a higher one.
    pub fn after(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&base64url(format!("e:{}", self.0).as_bytes()))
    }
}

/// Exactly what `Display` writes.
impl FromStr for Cursor {
    type Err = Error;

    fn from_str(text: &str) -> Result<Cursor, Error> {
        let id = unbase64url(text)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| text.strip_prefix("e:")?.parse().ok())
            .ok_or(Error::Cursor)?;
        let cursor = Cursor(id);
        if id < 0 || cursor.to_string() != text {
            return Err(Error::Cursor);
        }
        Ok(cursor)
    }
}

/// One answer of the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// One OCSF event a line, `application/x-ndjson`. Empty when there is
    /// nothing new.
    pub lines: String,
    /// Where to read on, now or later.
    pub next: Cursor,
}

/// Makes a page of the events that come after `after`, given with their ids.
///
/// Give it the first ones after `after`, in the order of their ids and with
/// none left out: what is missing here, the collector never sees.
pub fn page(after: Cursor, events: impl IntoIterator<Item = (i64, Event)>) -> Page {
    let mut page = Page {
        lines: String::new(),
        next: after,
    };
    for (id, event) in events {
        // JSON escapes line breaks, so an event never has one of its own.
        page.lines += &event.to_ocsf(id).to_string();
        page.lines.push('\n');
        page.next = Cursor(page.next.0.max(id));
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Actor};
    use serde_json::Value;

    fn event(label: &str) -> Event {
        Event {
            at: 5,
            core: Some("acme/notes".into()),
            by: Actor::Member {
                label: label.into(),
                uid: None,
            },
            from: None,
            what: Action::Pull { entries: 1 },
            refused: None,
        }
    }

    #[test]
    fn a_cursor_has_one_spelling() {
        assert_eq!(Cursor::default().to_string(), "ZTow");
        for id in [0, 1, 42, i64::MAX] {
            let text = Cursor(id).to_string();
            assert_eq!(text.parse(), Ok(Cursor(id)));
            assert_eq!(text.parse::<Cursor>().unwrap().after(), id);
        }
        for bad in [
            "",
            "42",
            "ZTow=",
            " ZTow",
            &base64url(b"e:"),
            &base64url(b"e:-1"),
            &base64url(b"e:+1"),
            &base64url(b"e:01"),
            &base64url(b"f:1"),
            &base64url(b"e:9223372036854775808"),
            &base64url(b"e:\xff"),
        ] {
            assert_eq!(bad.parse::<Cursor>(), Err(Error::Cursor), "{bad}");
        }
    }

    #[test]
    fn a_page_is_one_event_a_line_and_says_where_to_read_on() {
        // A label is what its owner typed.
        let hostile = "josh\"}\n{\"class_uid\":3002}\r\n\u{2028}";
        let events = [(7, event("emily")), (9, event(hostile))];
        let page = page(Cursor(6), events);
        assert_eq!(page.next, Cursor(9));
        assert!(page.lines.ends_with("}\n"));
        let lines: Vec<Value> = page
            .lines
            .split_terminator('\n')
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["metadata"]["uid"], "7");
        assert_eq!(lines[1]["actor"]["user"]["name"], hostile);
    }

    #[test]
    fn an_empty_page_stays_where_it_was() {
        let page = page(Cursor(6), []);
        assert_eq!((page.lines.as_str(), page.next), ("", Cursor(6)));
    }
}
