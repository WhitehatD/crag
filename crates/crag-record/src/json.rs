//! Canonical JSON: the one way to write a payload.
//!
//! A strict part of RFC 8785. One object, whose keys are 1 to 32 characters of
//! `a-z 0-9 _` in ascending byte order. A value is a string, a whole number
//! from 0 to 2^53 - 1, or a list of values, with lists at most 4 deep. No
//! whitespace outside strings, no nested object, null, boolean, fraction or
//! negative number. A string has the shortest escape where it needs one and
//! nowhere else, and is otherwise kept as given: no Unicode normalisation.
//!
//! Python's `json.dumps(v, sort_keys=True, separators=(",", ":"),
//! ensure_ascii=False)` gives the same bytes for these values.

use crate::Error;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// The largest number: the largest that every JSON reader reads exactly.
const NUMBER_MAX: u64 = crate::TIME_MAX;
/// How deep lists nest.
const LISTS: usize = 4;

const NOT_CANONICAL: Error = Error::Form("its words are not canonical JSON");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(u64),
    Str(String),
    List(Vec<Value>),
}

pub type Object = BTreeMap<String, Value>;

/// The bytes of an object. Refuses a key, a number or a depth of lists that
/// the format does not have.
pub fn encode(object: &Object) -> Result<Vec<u8>, Error> {
    let mut out = vec![b'{'];
    for (i, (key, value)) in object.iter().enumerate() {
        if !is_key(key) {
            return Err(NOT_CANONICAL);
        }
        if i > 0 {
            out.push(b',');
        }
        write_string(key, &mut out);
        out.push(b':');
        write_value(value, LISTS, &mut out)?;
    }
    out.push(b'}');
    Ok(out)
}

/// The object some bytes stand for. Refuses whatever [`encode`] would not have
/// written.
pub fn decode(bytes: &[u8]) -> Result<Object, Error> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| Reader(text).object())
        .ok_or(NOT_CANONICAL)
}

fn is_key(key: &str) -> bool {
    (1..=32).contains(&key.len())
        && key
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// How a character is written in a string, when not as itself. Writing and
/// reading both go by this.
fn escape(c: char) -> Option<Cow<'static, str>> {
    Some(match c {
        '"' => "\\\"".into(),
        '\\' => "\\\\".into(),
        '\u{8}' => "\\b".into(),
        '\t' => "\\t".into(),
        '\n' => "\\n".into(),
        '\u{c}' => "\\f".into(),
        '\r' => "\\r".into(),
        '\0'..='\u{1f}' => format!("\\u{:04x}", u32::from(c)).into(),
        _ => return None,
    })
}

fn write_string(text: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    let mut plain = 0;
    for (at, c) in text.char_indices() {
        if let Some(escape) = escape(c) {
            out.extend_from_slice(&text.as_bytes()[plain..at]);
            out.extend_from_slice(escape.as_bytes());
            plain = at + 1;
        }
    }
    out.extend_from_slice(&text.as_bytes()[plain..]);
    out.push(b'"');
}

/// Writes a value that may hold lists `lists` deep.
fn write_value(value: &Value, lists: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    match value {
        Value::Int(n) if *n <= NUMBER_MAX => out.extend_from_slice(n.to_string().as_bytes()),
        Value::Str(text) => write_string(text, out),
        Value::List(items) if lists > 0 => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_value(item, lists - 1, out)?;
            }
            out.push(b']');
        }
        _ => return Err(NOT_CANONICAL),
    }
    Ok(())
}

/// What is left to read. Each method takes one thing off the front, or gives
/// `None` when it is not there in its canonical form.
struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn eat(&mut self, text: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(text)?;
        Some(())
    }

    /// The object, with nothing after it.
    fn object(mut self) -> Option<Object> {
        let mut object = Object::new();
        self.eat("{")?;
        while self.eat("}").is_none() {
            if !object.is_empty() {
                self.eat(",")?;
            }
            let key = self.string()?;
            let in_order = object.last_key_value().is_none_or(|(last, _)| *last < key);
            if !is_key(&key) || !in_order {
                return None;
            }
            self.eat(":")?;
            let value = self.value(LISTS)?;
            object.insert(key, value);
        }
        self.0.is_empty().then_some(object)
    }

    /// A value that may hold lists `lists` deep.
    fn value(&mut self, lists: usize) -> Option<Value> {
        match self.0.as_bytes().first()? {
            b'"' => self.string().map(Value::Str),
            b'0'..=b'9' => self.number().map(Value::Int),
            b'[' if lists > 0 => {
                let mut items = Vec::new();
                self.eat("[")?;
                while self.eat("]").is_none() {
                    if !items.is_empty() {
                        self.eat(",")?;
                    }
                    items.push(self.value(lists - 1)?);
                }
                Some(Value::List(items))
            }
            _ => None,
        }
    }

    fn number(&mut self) -> Option<u64> {
        let end = self.0.find(|c: char| !c.is_ascii_digit());
        let (digits, rest) = self.0.split_at(end.unwrap_or(self.0.len()));
        self.0 = rest;
        let n = digits.parse().ok().filter(|n| *n <= NUMBER_MAX)?;
        (digits == "0" || !digits.starts_with('0')).then_some(n)
    }

    fn string(&mut self) -> Option<String> {
        self.eat("\"")?;
        let mut out = String::new();
        loop {
            let end = self.0.find(|c| escape(c).is_some())?;
            out.push_str(&self.0[..end]);
            self.0 = &self.0[end..];
            if self.eat("\"").is_some() {
                return Some(out);
            }
            // The character an escape seems to stand for. It is right only
            // when that character is written with this very escape.
            let c = match self.0.as_bytes().get(1)? {
                b'b' => '\u{8}',
                b't' => '\t',
                b'n' => '\n',
                b'f' => '\u{c}',
                b'r' => '\r',
                b'u' => char::from(u8::from_str_radix(self.0.get(4..6)?, 16).ok()?),
                other => char::from(*other),
            };
            self.eat(&escape(c)?)?;
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Object {
        Object::from([("a".to_string(), value)])
    }

    /// Lists nested `deep` times around nothing.
    fn nested(deep: usize) -> Value {
        (1..deep).fold(Value::List(vec![]), |inner, _| Value::List(vec![inner]))
    }

    #[test]
    fn what_decode_takes_encode_gives_back() {
        for text in [
            "{}",
            r#"{"a":0}"#,
            r#"{"a":9007199254740991}"#,
            r#"{"a":""}"#,
            r#"{"a":[]}"#,
            r#"{"a":[[[[1,"x"],[]]],2]}"#,
            r#"{"0":1,"_":2,"a":3,"a_":4,"aa":5,"b":6}"#,
            r#"{"abcdefghijklmnopqrstuvwxyz_01234":"32 characters"}"#,
            r#"{"a":"\"\\\b\t\n\f\r\u0000\u0001\u001f/ 'x'"}"#,
        ] {
            let read = decode(text.as_bytes()).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(encode(&read).unwrap(), text.as_bytes(), "{text}");
        }
    }

    #[test]
    fn a_string_is_kept_as_given() {
        // An accented e in one character and in two, DEL, a line separator and
        // a character outside the basic plane are all written as themselves.
        let given = "\0\u{7f}\u{2028}\u{1f980} \u{e9} e\u{301}";
        let written = "{\"a\":\"\\u0000\u{7f}\u{2028}\u{1f980} \u{e9} e\u{301}\"}";
        let value = object(Value::Str(given.into()));
        assert_eq!(encode(&value).unwrap(), written.as_bytes());
        assert_eq!(decode(written.as_bytes()).unwrap(), value);
    }

    #[test]
    fn every_character_survives_the_round_trip() {
        let all: String = (0..=0x2100).filter_map(char::from_u32).collect();
        let value = object(Value::Str(all));
        assert_eq!(decode(&encode(&value).unwrap()).unwrap(), value);
    }

    #[test]
    fn decode_refuses_any_other_spelling() {
        let refused: &[&[u8]] = &[
            b"",
            b"[]",
            b"1",
            b"{",
            // Whitespace, commas and what follows.
            b" {}",
            b"{}\n",
            b"{}{}",
            b"{ }",
            br#"{"a": 1}"#,
            br#"{"a":1 }"#,
            br#"{"a":1, "b":2}"#,
            br#"{"a":1,}"#,
            br#"{,"a":1}"#,
            br#"{"a":1"b":2}"#,
            br#"{"a":[1,]}"#,
            br#"{"a":[,1]}"#,
            br#"{"a":[1 ,2]}"#,
            br#"{"a":[1}"#,
            br#"{"a"}"#,
            br#"{"a":}"#,
            // Keys.
            br#"{"b":1,"a":2}"#,
            br#"{"a":1,"a":1}"#,
            br#"{"A":1}"#,
            br#"{"a-b":1}"#,
            br#"{"":1}"#,
            br#"{"\u0061":1}"#,
            br#"{"abcdefghijklmnopqrstuvwxyz_012345":1}"#,
            br#"{a:1}"#,
            // Numbers.
            br#"{"a":1.0}"#,
            br#"{"a":01}"#,
            br#"{"a":00}"#,
            br#"{"a":-1}"#,
            br#"{"a":-0}"#,
            br#"{"a":+1}"#,
            br#"{"a":1e3}"#,
            br#"{"a":9007199254740992}"#,
            br#"{"a":18446744073709551617}"#,
            // Values the format does not have.
            br#"{"a":null}"#,
            br#"{"a":true}"#,
            br#"{"a":NaN}"#,
            br#"{"a":{}}"#,
            br#"{"a":[{}]}"#,
            br#"{"a":[[[[[]]]]]}"#,
            // Strings.
            br#"{"a":"\/"}"#,
            br#"{"a":"\u0061"}"#,
            br#"{"a":"\u001F"}"#,
            br#"{"a":"\u000a"}"#,
            br#"{"a":"\u0022"}"#,
            br#"{"a":"\u00+f"}"#,
            br#"{"a":"\u00e9"}"#,
            br#"{"a":"\ud800"}"#,
            br#"{"a":"\x"}"#,
            br#"{"a":"\"#,
            br#"{"a":"\u00"#,
            br#"{"a":"x"#,
            br#"{"a":'x'}"#,
            b"{\"a\":\"\n\"}",
            b"{\"a\":\"\nn\"}",
            b"{\"a\":\"\\\xc3\xa9\"}",
            b"{\"a\":\"\xff\"}",
            // Half of a surrogate pair, written in bytes.
            b"{\"a\":\"\xed\xa0\x80\"}",
        ];
        for bytes in refused {
            assert_eq!(
                decode(bytes),
                Err(NOT_CANONICAL),
                "{}",
                String::from_utf8_lossy(bytes)
            );
        }
    }

    /// Changes every byte of a payload to every other value. Whatever is still
    /// read is written back as it was read.
    #[test]
    fn nothing_has_two_spellings() {
        let mut bytes = br#"{"a":[["x\n",10],[]],"b_1":"\u001f\"/"}"#.to_vec();
        let mut read = 0;
        for at in 0..bytes.len() {
            let was = bytes[at];
            for value in 0..=255 {
                bytes[at] = value;
                if let Ok(object) = decode(&bytes) {
                    assert_eq!(encode(&object).unwrap(), bytes);
                    read += 1;
                }
            }
            bytes[at] = was;
        }
        assert!(read > bytes.len(), "{read}");
    }

    #[test]
    fn encode_refuses_what_the_format_does_not_have() {
        assert!(encode(&object(nested(LISTS))).is_ok());
        assert!(encode(&object(Value::Int(NUMBER_MAX))).is_ok());
        for value in [nested(LISTS + 1), Value::Int(NUMBER_MAX + 1)] {
            assert_eq!(encode(&object(value)), Err(NOT_CANONICAL));
        }
        for key in ["", "A", "a b", "é", &"a".repeat(33)] {
            let object = Object::from([(key.to_string(), Value::Int(0))]);
            assert_eq!(encode(&object), Err(NOT_CANONICAL), "{key}");
        }
    }

    /// Deep nesting ends at the limit instead of using up the stack.
    #[test]
    fn a_million_brackets_are_refused() {
        let bytes = [br#"{"a":"#.to_vec(), vec![b'['; 1 << 20]].concat();
        assert_eq!(decode(&bytes), Err(NOT_CANONICAL));
    }
}
