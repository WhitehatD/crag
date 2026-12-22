//! The feed a log collector pulls: JSON Lines, a page at a time.

use crate::{Error, Event};
use crag_crypto::encoding::{base64url, unbase64url};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::fmt;
use std::str::FromStr;

/// How far a collector has read: the event it had last. The default is before
/// the first one.
///
/// A collector gets it as text it does not look into, and gives it back to
/// read on. It has the event's time as well as its id, because the id alone
/// is given again when a backup is restored, and every server has a first one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    id: i64,
    at: u64,
}

impl Cursor {
    /// The id of the event it stands at, or 0. [`page`] takes the rows from this
    /// one on, **with this one**.
    pub fn id(self) -> i64 {
        self.id
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&base64url(format!("e:{}:{}", self.id, self.at).as_bytes()))
    }
}

/// Exactly what `Display` writes. Only [`page`] can tell whether this log gave
/// it.
impl FromStr for Cursor {
    type Err = Error;

    fn from_str(text: &str) -> Result<Cursor, Error> {
        let read = || {
            let plain = String::from_utf8(unbase64url(text).ok()?).ok()?;
            let (id, at) = plain.strip_prefix("e:")?.split_once(':')?;
            Some(Cursor {
                id: id.parse().ok()?,
                at: at.parse().ok()?,
            })
        };
        let one_spelling = |cursor: &Cursor| cursor.id >= 0 && cursor.to_string() == text;
        read().filter(one_spelling).ok_or(Error::Cursor)
    }
}

/// Who a page is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// Whoever runs the server. They read everything.
    Admin,
    /// Who made a core. They may be whom a legal hold is about, so they read that
    /// there is one, and not on what or why. The same goes for what this version
    /// does not know, since nobody can say what that is. `unmapped.withheld` is
    /// `true` where something was left out.
    Owner,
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

/// Makes a page of what comes after `after`.
///
/// `rows` are those of the log from [`Cursor::id`] on, each with its id and the
/// JSON of its [`Event`]: in the order of their ids, with none left out, and
/// with the one the cursor stands at. That one is not in the page. It shows
/// that this is the log the cursor is from: when it is missing or is another
/// event, the collector would miss events and not know, and gets
/// [`Error::Cursor`].
pub fn page(
    after: Cursor,
    rows: impl IntoIterator<Item = (i64, String)>,
    reader: Reader,
) -> Result<Page, Error> {
    let mut page = Page {
        lines: String::new(),
        next: after,
    };
    let mut found = after == Cursor::default();
    for (id, text) in rows {
        let unreadable = |_| Error::Row(id);
        let stored: Value = serde_json::from_str(&text).map_err(unreadable)?;
        let event = Event::deserialize(&stored).map_err(unreadable)?;
        let here = Cursor { id, at: event.at };
        if !found {
            if here != after {
                break;
            }
            found = true;
            continue;
        }
        let known = serde_json::to_value(&event).unwrap_or_default();
        let ocsf = event.to_ocsf(id, reader, unknown(&stored, &known));
        // JSON escapes line breaks, so an event never has one of its own.
        page.lines += &ocsf.to_string();
        page.lines.push('\n');
        if id > page.next.id {
            page.next = here;
        }
    }
    match found {
        true => Ok(page),
        false => Err(Error::Cursor),
    }
}

/// What is `stored` and not `known`: fields that a later version wrote, where
/// they were, so that none is left out without a word.
fn unknown(stored: &Value, known: &Value) -> Option<Value> {
    if stored == known {
        return None;
    }
    let (Value::Object(stored), Value::Object(known)) = (stored, known) else {
        return Some(stored.clone());
    };
    let fields = stored.iter().filter_map(|(name, stored)| {
        let known = known.get(name).unwrap_or(&Value::Null);
        Some((name.clone(), unknown(stored, known)?))
    });
    let fields: Map<String, Value> = fields.collect();
    (!fields.is_empty()).then(|| fields.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cursor(id: i64, at: u64) -> Cursor {
        Cursor { id, at }
    }

    fn stored(at: u64, label: &str) -> String {
        json!({
            "at": at, "core": "acme/notes", "by": {"member": {"label": label}},
            "what": {"kind": "core.pull", "entries": 1},
        })
        .to_string()
    }

    fn lines(page: &Page) -> Vec<Value> {
        let lines = page.lines.split_terminator('\n');
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// The one event of a page.
    fn read(stored: Value, reader: Reader) -> Value {
        let page = page(Cursor::default(), [(1, stored.to_string())], reader);
        let [event] = lines(&page.unwrap()).try_into().unwrap();
        event
    }

    #[test]
    fn a_cursor_has_one_spelling() {
        assert_eq!(Cursor::default().to_string(), "ZTowOjA");
        for (id, at) in [
            (0, 0),
            (1, 5),
            (42, 1_797_926_400_123),
            (i64::MAX, u64::MAX),
        ] {
            let cursor = cursor(id, at);
            assert_eq!(cursor.to_string().parse(), Ok(cursor));
            assert_eq!(cursor.id(), id);
        }
        for bad in [
            "",
            "42",
            "ZTowOjA=",
            " ZTowOjA",
            // What crag.sh's own feed gives.
            &base64url(b"e:9000"),
            &base64url(b"e:"),
            &base64url(b"e::"),
            &base64url(b"e:-1:5"),
            &base64url(b"e:+1:5"),
            &base64url(b"e:01:5"),
            &base64url(b"e:1:05"),
            &base64url(b"e:1:5:"),
            &base64url(b"f:1:5"),
            &base64url(b"e:9223372036854775808:5"),
            &base64url(b"e:\xff:5"),
        ] {
            assert_eq!(bad.parse::<Cursor>(), Err(Error::Cursor), "{bad}");
        }
    }

    #[test]
    fn a_page_is_one_event_a_line_and_says_where_to_read_on() {
        // A label is what its owner typed.
        let hostile = "josh\"}\n{\"class_uid\":3002}\r\n\u{2028}";
        let rows = [
            (6, stored(10, "sarah")),
            (7, stored(20, "emily")),
            (9, stored(20, hostile)),
        ];
        let page = page(cursor(6, 10), rows, Reader::Admin).unwrap();
        assert_eq!(page.next, cursor(9, 20));
        assert!(page.lines.ends_with("}\n"));
        let lines = lines(&page);
        assert_eq!(lines.len(), 2, "the one it stands at was read before");
        assert_eq!(lines[0]["metadata"]["uid"], "7-20");
        assert_eq!(lines[1]["actor"]["user"]["name"], hostile);
    }

    #[test]
    fn an_empty_page_stays_where_it_was() {
        let rows = [(6, stored(10, "emily"))];
        let last = page(cursor(6, 10), rows, Reader::Admin).unwrap();
        assert_eq!((last.lines.as_str(), last.next), ("", cursor(6, 10)));
        let empty = page(Cursor::default(), [], Reader::Admin).unwrap();
        assert_eq!((empty.lines.as_str(), empty.next), ("", Cursor::default()));
    }

    #[test]
    fn a_cursor_that_is_not_from_this_log_is_an_error() {
        let ask = |rows: &[(i64, u64)]| {
            let rows = rows.iter().map(|(id, at)| (*id, stored(*at, "emily")));
            page(cursor(9000, 50), rows.collect::<Vec<_>>(), Reader::Admin)
        };
        assert!(ask(&[(9000, 50), (9001, 51)]).is_ok());
        // Past the end of the log, at another event, and at one that is gone.
        for rows in [&[][..], &[(9000, 60), (9001, 61)], &[(9001, 51)]] {
            assert_eq!(ask(rows), Err(Error::Cursor), "{rows:?}");
        }
    }

    #[test]
    fn an_actor_of_a_later_version_does_not_stop_the_feed() {
        let workload = json!({"workload": {"issuer": "ci.example", "subject": "deploy"}});
        for (by, kind, name) in [
            (workload.clone(), "workload", workload.to_string()),
            (json!("auditor"), "auditor", "auditor".into()),
            // A kind it knows, in a form it does not.
            (json!({"member": 7}), "member", r#"{"member":7}"#.into()),
            (json!(7), "unknown to this version", "7".into()),
        ] {
            let stored = json!({"at": 5, "by": by, "what": {"kind": "core.delete"}});
            for reader in [Reader::Admin, Reader::Owner] {
                let user = &read(stored.clone(), reader)["actor"]["user"];
                let expected = json!({"type_id": 99, "type": kind, "name": name});
                assert_eq!(*user, expected);
            }
        }
    }

    #[test]
    fn what_a_later_version_added_is_passed_on() {
        let stored = json!({
            "at": 5,
            "core": {"id": "77", "name": "acme/notes"},
            "session": "s1",
            "by": {"member": {"label": "emily", "device": "laptop"}},
            "from": {"ip": "203.0.113.9", "port": 443},
            "what": {"kind": "core.push", "entries": 3, "bytes": 9, "parts": 2},
            "refused": {"policy": "p7"},
        });
        let told = read(stored.clone(), Reader::Admin);
        assert_eq!(told["actor"]["user"]["name"], "emily");
        assert_eq!(told["status"], "Failure");
        assert_eq!(told["status_detail"], r#"{"policy":"p7"}"#);
        let expected = json!({
            "entries": 3, "bytes": 9,
            "unknown": {
                "core": {"id": "77", "name": "acme/notes"},
                "session": "s1",
                "by": {"member": {"device": "laptop"}},
                "from": {"ip": "203.0.113.9", "port": 443},
                "what": {"parts": 2},
            },
        });
        assert_eq!(told["unmapped"], expected);

        // It cannot say whether that is confidential.
        let told = read(stored, Reader::Owner);
        let expected = json!({"entries": 3, "bytes": 9, "withheld": true});
        assert_eq!(told["unmapped"], expected);
        assert_eq!(told["status"], "Failure");
        assert!(!told.to_string().contains("p7"));
    }

    /// Skipped, it would be hidden.
    #[test]
    fn a_row_that_is_no_event_stops_the_feed_and_is_named() {
        for bad in ["", "{}", r#"{"at":"now","by":"admin","what":{}}"#] {
            let rows = [(1, stored(5, "emily")), (2, bad.into())];
            let page = page(Cursor::default(), rows, Reader::Admin);
            assert_eq!(page, Err(Error::Row(2)), "{bad}");
        }
    }

    /// Josh owns the core, and the hold is about him.
    #[test]
    fn an_owner_does_not_read_what_a_hold_is_on_or_why() {
        let on = json!({"type": "person", "name": "Josh Miller"});
        let held = "legal hold by Sarah Lopez: investigation of Josh";
        let later = json!({"kind": "core.hold.extend", "reason": "investigation of Josh"});
        for (what, refused) in [
            (
                json!({"kind": "core.hold.place", "on": on, "reason": "investigation of Josh"}),
                None,
            ),
            (
                json!({"kind": "core.hold.release", "on": on, "reason": "investigation of Josh"}),
                Some(json!("the matter about Josh is not over")),
            ),
            (
                json!({"kind": "core.entries.delete", "entries": 1}),
                Some(json!({"held": held})),
            ),
            (later, None),
        ] {
            let stored = json!({
                "at": 5, "core": "acme/notes", "by": "admin", "what": what, "refused": refused,
            });
            let kind = &what["kind"];
            let told = read(stored.clone(), Reader::Admin).to_string();
            assert!(told.contains("investigation of Josh"), "{told}");
            let told = read(stored, Reader::Owner);
            assert_eq!(told["metadata"]["event_code"], *kind);
            assert_eq!(told["unmapped"]["withheld"], true, "{kind}");
            let told = told.to_string();
            assert!(!told.contains("Josh"), "{told}");
        }
    }
}
