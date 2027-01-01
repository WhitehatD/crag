//! As much of DER (ITU-T X.690) as it takes to read a certificate whose signature
//! was checked before: elements one after the other, each with its tag, a length in
//! its one shortest form, and its content.

pub(crate) const INTEGER: u8 = 0x02;
pub(crate) const BIT_STRING: u8 = 0x03;
pub(crate) const OCTET_STRING: u8 = 0x04;
pub(crate) const OID: u8 = 0x06;
pub(crate) const UTF8: u8 = 0x0c;
pub(crate) const UTC_TIME: u8 = 0x17;
pub(crate) const SEQUENCE: u8 = 0x30;

/// What is left to read.
#[derive(Clone, Copy)]
pub(crate) struct Der<'a>(pub(crate) &'a [u8]);

/// One element.
#[derive(Clone, Copy)]
pub(crate) struct Element<'a> {
    pub(crate) tag: u8,
    pub(crate) content: &'a [u8],
    /// With its tag and length, as it is signed.
    pub(crate) whole: &'a [u8],
}

impl<'a> Der<'a> {
    pub(crate) fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// The next element.
    pub(crate) fn any(&mut self) -> Option<Element<'a>> {
        let all = self.0;
        let (&[tag, first], rest) = all.split_first_chunk::<2>()?;
        // A tag number of more than one byte is in no certificate.
        if tag & 0x1f == 0x1f {
            return None;
        }
        let (length, rest) = match first {
            0..=0x7f => (usize::from(first), rest),
            0x81 => {
                let (&[n], rest) = rest.split_first_chunk::<1>()?;
                (Some(usize::from(n)).filter(|n| *n > 0x7f)?, rest)
            }
            0x82 => {
                let (n, rest) = rest.split_first_chunk::<2>()?;
                let n = usize::from(u16::from_be_bytes(*n));
                (Some(n).filter(|n| *n > 0xff)?, rest)
            }
            _ => return None,
        };
        let content = rest.get(..length)?;
        self.0 = &rest[length..];
        Some(Element {
            tag,
            content,
            whole: &all[..all.len() - self.0.len()],
        })
    }

    /// The content of the next element, which has this tag.
    pub(crate) fn take(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.any().filter(|e| e.tag == tag).map(|e| e.content)
    }

    /// The elements inside the next one, which has this tag.
    pub(crate) fn inside(&mut self, tag: u8) -> Option<Der<'a>> {
        self.take(tag).map(Der)
    }

    /// The content of the one element there is, which has this tag.
    pub(crate) fn only(mut self, tag: u8) -> Option<&'a [u8]> {
        self.take(tag).filter(|_| self.is_empty())
    }
}

/// The bytes of a BIT STRING of whole bytes.
pub(crate) fn bits(content: &[u8]) -> Option<&[u8]> {
    content.strip_prefix(&[0])
}

/// Seconds since 1970 of a UTCTime, `YYMMDDHHMMSSZ`, which RFC 5280 reads as a year from 1950
/// to 2049.
pub(crate) fn utc_time(content: &[u8]) -> Option<i64> {
    let digits = content.strip_suffix(b"Z").filter(|d| d.len() == 12)?;
    let two = |at: usize| -> Option<i64> {
        let pair = std::str::from_utf8(&digits[at..at + 2]).ok()?;
        pair.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| pair.parse().ok())?
    };
    let year = match two(0)? {
        y @ 50.. => 1900 + y,
        y => 2000 + y,
    };
    let (month, day) = (two(2)?, two(4)?);
    let (hour, minute, second) = (two(6)?, two(8)?, two(10)?);
    let in_range = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    if !in_range {
        return None;
    }
    // Days since 1970 of a date, counting years from March.
    let y = year - i64::from(month <= 2);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = y * 365 + y / 4 - y / 100 + y / 400 + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}
