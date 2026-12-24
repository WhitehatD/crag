//! The local clock, for the few places crag tells a person what time it is.
//!
//! The ledger stores UTC ([`crate::store::stamp::utcnow_iso`]); a reader
//! reads its own wall clock. A hook says when it checked, and a session rule
//! says when a call was made, in local time to the minute. Where this
//! device's offset cannot be found (some platforms refuse it inside a
//! multi-threaded process) the time is UTC and says so with a trailing `UTC`.

use time::{OffsetDateTime, UtcOffset};

/// Seconds since the epoch of a timestamp as crag writes them
/// (`2026-09-22T21:33:28.000000+00:00`); `None` when it does not parse.
pub fn unix_seconds(iso: &str) -> Option<i64> {
    let date = iso.get(0..10)?;
    let time = iso.get(11..19)?;
    let mut d = date.split('-').map(|p| p.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(|p| p.parse::<i64>());
    let (hh, mm, ss) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// The instant in this device's offset, and whether that offset is known.
fn local(at: OffsetDateTime) -> (OffsetDateTime, bool) {
    match UtcOffset::local_offset_at(at) {
        Ok(offset) => (at.to_offset(offset), true),
        Err(_) => (at, false),
    }
}

fn minute(at: OffsetDateTime) -> String {
    let (t, known) = local(at);
    let utc = if known { "" } else { " UTC" };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}{utc}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

/// Now, local, to the minute: `2026-10-02 14:03`.
pub fn now_minute() -> String {
    let micros = crate::store::stamp::now().as_micros() as i128;
    minute(
        OffsetDateTime::from_unix_timestamp_nanos(micros * 1000)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH),
    )
}

/// A stored UTC timestamp, local, to the minute; the stored text's first 16
/// characters when it does not parse.
pub fn local_minute(iso: &str) -> String {
    unix_seconds(iso)
        .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok())
        .map(minute)
        .unwrap_or_else(|| iso.chars().take(16).collect::<String>().replace('T', " "))
}

/// A stored UTC timestamp's local clock time: `22:14`.
pub fn local_clock(iso: &str) -> String {
    let m = local_minute(iso);
    m.split_once(' ').map_or(m.clone(), |(_, t)| t.to_string())
}

/// The first and the last second of each stretch of time `question` names or
/// counts back to ([`crag_find::when::days`]), by the clock on this device's wall.
pub fn during(question: &str) -> Vec<(u32, u32)> {
    let now = crate::store::stamp::now().as_secs() as i64;
    let offset = |at: i64| {
        OffsetDateTime::from_unix_timestamp(at)
            .map_or(0, |at| i64::from(local(at).0.offset().whole_seconds()))
    };
    // In summer a clock can be an hour further than it is today.
    let second = |day: i64| {
        let midnight = day * 86_400;
        let there = midnight - offset(midnight - offset(now));
        there.clamp(0, i64::from(u32::MAX)) as u32
    };
    let days = crag_find::when::days(question, (now + offset(now)).div_euclid(86_400));
    let of = days.into_iter();
    of.map(|(from, to)| (second(from), second(to + 1).saturating_sub(1)))
        .collect()
}

/// The day of the week of a stored timestamp here, in three letters.
pub fn local_weekday(iso: &str) -> &'static str {
    const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let at = unix_seconds(iso).and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok());
    at.map_or("", |at| {
        NAMES[usize::from(local(at).0.weekday().number_days_from_monday())]
    })
}

/// The local date of an instant given in seconds since the epoch:
/// `2026-09-30`.
pub fn date_of_unix(secs: i64) -> String {
    OffsetDateTime::from_unix_timestamp(secs)
        .map(minute)
        .map(|m| m.chars().take(10).collect())
        .unwrap_or_default()
}

/// The local day of an instant in microseconds, as a person writes it:
/// `3 November 2026`.
pub fn day_in_words(micros: u64) -> String {
    let at = OffsetDateTime::from_unix_timestamp((micros / 1_000_000) as i64)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let (t, _) = local(at);
    format!("{} {} {}", t.day(), t.month(), t.year())
}

/// The same day as a list or a heading has it: `2026-11-03`.
pub fn day(micros: u64) -> String {
    date_of_unix((micros / 1_000_000) as i64)
}

/// The date of a stored timestamp, as stored: `2026-09-30`.
pub fn date(iso: &str) -> &str {
    iso.get(0..10).unwrap_or(iso)
}

/// The day of an instant in microseconds since the epoch, as a letter writes it:
/// `December 21, 2026`. In UTC, so it is the same wherever it is written.
pub fn long_date(micros: u64) -> String {
    OffsetDateTime::from_unix_timestamp((micros / 1_000_000) as i64)
        .map(|at| format!("{} {}, {}", at.month(), at.day(), at.year()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_written_as_in_a_letter() {
        let day = |iso: &str| long_date(crate::store::stamp::parse_iso_micros(iso).unwrap());
        assert_eq!(day("2026-12-21T23:59:59+00:00"), "December 21, 2026");
        assert_eq!(day("2026-01-02"), "January 2, 2026");
        assert_eq!(long_date(u64::MAX), "");
    }

    #[test]
    fn a_stored_timestamp_reads_back_as_seconds() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(
            unix_seconds("2026-10-02T14:03:59.123456+00:00"),
            Some(1_790_949_839)
        );
        assert_eq!(unix_seconds("not a time"), None);
    }

    #[test]
    fn a_day_is_one_day_however_it_is_written() {
        for hours in 0..48 {
            let at = 1_790_949_839_000_000 + hours * 3_600_000_000;
            let words = day_in_words(at);
            let number: u8 = day(at)[8..].parse().unwrap();
            assert_eq!(words.split(' ').next().unwrap(), number.to_string());
        }
    }

    #[test]
    fn a_day_asked_about_is_all_of_it_and_has_its_name() {
        let days = during("what was said on 2026-10-02?");
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].1 - days[0].0, 86_399);
        assert_eq!(date_of_unix(days[0].0.into()), "2026-10-02");
        assert_eq!(date_of_unix(days[0].1.into()), "2026-10-02");
        // In winter and in summer.
        for day in ["2026-01-15", "2026-04-15", "2026-07-15", "2026-11-15"] {
            let days = during(&format!("what was said on {day}?"));
            assert_eq!(date_of_unix(days[0].0.into()), day);
            assert!(date_of_unix(i64::from(days[0].0) - 1).as_str() < day);
            assert_eq!(date_of_unix(days[0].1.into()), day);
        }
        assert!(during("what was said?").is_empty());
        assert_eq!(local_weekday("2026-10-02T12:00:00+00:00"), "Fri");
        assert_eq!(local_weekday("garbage"), "");
    }

    #[test]
    fn a_minute_has_a_date_a_space_and_a_clock() {
        let m = local_minute("2026-10-02T14:03:59.000000+00:00");
        assert_eq!(
            m.len(),
            "2026-10-02 14:03".len() + m.ends_with(" UTC") as usize * 4
        );
        assert_eq!(&m[4..5], "-");
        assert_eq!(&m[10..11], " ");
        assert_eq!(local_minute("garbage"), "garbage");
        assert_eq!(date("2026-09-30T08:00:00+00:00"), "2026-09-30");
    }
}
