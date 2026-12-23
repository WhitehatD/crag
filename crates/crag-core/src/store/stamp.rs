//! The ledger's one timestamp spelling, and who was in the room.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A replayed moment, in microseconds since the epoch; 0 when the clock is
/// the system's. Only a replay sets it ([`set_replay_clock`]), so a recorded
/// history is stored and delivered at the time it happened.
static REPLAY_MICROS: AtomicU64 = AtomicU64::new(0);

/// Set the clock every ledger timestamp reads to `unix_micros`, or back to
/// the system clock with 0.
pub fn set_replay_clock(unix_micros: u64) {
    REPLAY_MICROS.store(unix_micros, Ordering::SeqCst);
}

/// Now, as time since the epoch: the replayed moment when one is set (by
/// [`set_replay_clock`], or for a short-lived process by `CRAG_REPLAY_AT`,
/// an ISO-8601 instant), else the system clock.
pub fn now() -> Duration {
    let set = REPLAY_MICROS.load(Ordering::SeqCst);
    if set > 0 {
        return Duration::from_micros(set);
    }
    if let Some(at) = std::env::var("CRAG_REPLAY_AT")
        .ok()
        .and_then(|v| parse_iso_micros(&v))
    {
        return Duration::from_micros(at);
    }
    system()
}

/// The system's own clock, as time since the epoch; zero when it is set before that.
/// Nothing in crag asks Rust's library instead: on a 32-bit Linux that asks for the
/// time in 32 bits, and panics from 19 January 2038 on. There the kernel is asked.
pub fn system() -> Duration {
    #[cfg(all(target_os = "linux", target_pointer_width = "32"))]
    {
        // `clock_gettime64`, the same number on every 32-bit processor. A kernel
        // before 5.1 has none, and no way to tell a time after 2038 either.
        const CLOCK_GETTIME64: libc::c_long = 403;
        let mut at = [0i64; 2];
        // SAFETY: the kernel writes the seconds and the nanoseconds, 64 bits each,
        // to the two places given, which are ours.
        let r = unsafe { libc::syscall(CLOCK_GETTIME64, libc::CLOCK_REALTIME, at.as_mut_ptr()) };
        if r == 0 {
            return u64::try_from(at[0])
                .map(|s| Duration::new(s, at[1] as u32))
                .unwrap_or_default();
        }
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Microseconds since the epoch of a date as the ledger holds them: an ISO-8601
/// instant such as `2026-11-30T21:31:05.123Z` or `2026-11-30T22:31:05+01:00`,
/// the same with a space in place of the `T`, or a day alone, which stands for
/// its midnight. Without an offset it is UTC. `None` for anything else, for a
/// day no month has, and for a time before 1970.
pub fn parse_iso_micros(s: &str) -> Option<u64> {
    let s = s.trim();
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, "00:00:00"));
    let [year, month, day] = numbers(date, '-')?;
    let zone = time.find(['Z', '+', '-']).unwrap_or(time.len());
    let (clock, zone) = time.split_at(zone);
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
    let [hour, minute, second] = numbers(clock, ':')?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let micros: i64 = format!("{fraction:0<6}")[..6].parse().ok()?;

    let (yy, mm) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let midnight = (era * 146_097 + doe - 719_468) * 86_400;
    // A day no month has comes back as another one.
    let (y, m, d, ..) = civil_from_unix(midnight);
    if (y, i64::from(m), i64::from(d)) != (year, month, day) {
        return None;
    }
    let seconds = midnight + hour * 3600 + minute * 60 + second - offset_seconds(zone)?;
    u64::try_from(seconds * 1_000_000 + micros).ok()
}

/// Three whole numbers of at most four digits with `between` between them.
fn numbers(s: &str, between: char) -> Option<[i64; 3]> {
    let mut parts = s.split(between).map(|part| {
        let digits = part.bytes().all(|b| b.is_ascii_digit()) && part.len() <= 4;
        digits.then(|| part.parse().ok()).flatten()
    });
    let three = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(three)
}

/// How far a time zone is ahead of UTC: `Z` or nothing for UTC itself, else
/// `+01:00`, `-0530` or `+01`.
fn offset_seconds(zone: &str) -> Option<i64> {
    let ahead = match zone.as_bytes().first() {
        None => return Some(0),
        Some(b'Z') => return (zone == "Z").then_some(0),
        Some(b'-') => -1,
        Some(_) => 1,
    };
    let digits = zone[1..].replacen(':', "", 1);
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !matches!(digits.len(), 2 | 4) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = match &digits[2..] {
        "" => 0,
        minutes => minutes.parse().ok()?,
    };
    (hours <= 23 && minutes <= 59).then_some(ahead * (hours * 3600 + minutes * 60))
}

/// Canonical TEXT timestamp: offset-aware UTC, ISO-8601 with a `T` separator.
///
/// Never SQLite's `datetime('now')`, whose space-separated form sorts BEFORE
/// ISO-T lexically and silently corrupts same-day ordering.
pub fn utcnow_iso() -> String {
    iso_of_micros(now_micros())
}

/// Now, in microseconds since the epoch: what an entry of the record holds.
pub fn now_micros() -> u64 {
    now().as_micros() as u64
}

/// The [`utcnow_iso`] form of the instant `at` after the epoch.
pub fn iso(at: Duration) -> String {
    iso_of_micros(at.as_micros() as u64)
}

/// The [`utcnow_iso`] form of an instant in microseconds since the epoch.
/// [`parse_iso_micros`] reads the same number back from it.
pub fn iso_of_micros(micros: u64) -> String {
    let (y, mo, d, h, mi, s) = civil_from_unix((micros / 1_000_000) as i64);
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{:06}+00:00",
        micros % 1_000_000
    )
}

/// The [`utcnow_iso`] form of the instant `days` before now — a cutoff that
/// compares lexically against stored timestamps.
pub fn utc_iso_days_ago(days: u64) -> String {
    utc_iso_seconds_ago(days * 86_400)
}

/// The [`utcnow_iso`] form of the instant `seconds` before now, to the second.
pub fn utc_iso_seconds_ago(seconds: u64) -> String {
    let now = now();
    let secs = now.as_secs().saturating_sub(seconds) as i64;
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.000000+00:00")
}

fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Who was in the room. Stamped by crag and the harness, never by the agent.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub session_id: Option<String>,
    pub harness: Option<String>,
    pub answering_model: Option<String>,
}

#[cfg(test)]
mod replay_clock {
    use super::*;

    /// An entry holds the number and the ledger the text.
    #[test]
    fn a_time_is_the_same_number_after_it_was_text() {
        for (micros, text) in [
            (0, "1970-01-01T00:00:00.000000+00:00"),
            (1_709_210_096_000_007, "2024-02-29T12:34:56.000007+00:00"),
            (crag_record::TIME_MAX, "2255-06-05T23:47:34.740991+00:00"),
        ] {
            assert_eq!(iso_of_micros(micros), text);
            assert_eq!(parse_iso_micros(text), Some(micros));
        }
    }

    /// The ledger never checked the dates it was given.
    #[test]
    fn every_way_the_ledger_writes_a_date_is_read() {
        let noon = parse_iso_micros("2026-06-02T12:00:00Z").unwrap();
        for same in [
            "2026-06-02T12:00:00",
            "2026-06-02 12:00:00",
            " 2026-06-02 12:00:00.000000+00:00 ",
            "2026-06-02T14:00:00+02:00",
            "2026-06-02T14:00:00+02",
            "2026-06-02T06:30:00-0530",
            "2026-06-01T23:30:00.0-12:30",
        ] {
            assert_eq!(parse_iso_micros(same), Some(noon), "{same}");
        }
        let day = parse_iso_micros("2026-06-02").unwrap();
        assert_eq!(noon - day, 12 * 3_600_000_000);
        let half = parse_iso_micros("2026-06-02T12:00:00.5000009Z");
        assert_eq!(half, Some(noon + 500_000), "past the microsecond is cut");
        for not_one in [
            "",
            "yesterday",
            "2026",
            "2026-06",
            "2026-02-30",
            "2026-13-01",
            "2026-00-10",
            "2026-06-00",
            "2026-06-02T",
            "2026-06-02T12:00",
            "2026-06-02T24:00:00",
            "2026-06-02T12:60:00",
            "2026-06-02T12:00:00.",
            "2026-06-02T12:00:00.1\u{e9}",
            "2026-06-02T12:00:00Zulu",
            "2026-06-02T12:00:00+1",
            "2026-06-02T12:00:00+0\u{e9}",
            "2026-06-02T12:00:00+24:00",
            "-026-06-02",
            "+2026-06-02",
            "2026-06-02-03",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(parse_iso_micros(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn an_iso_instant_round_trips_through_the_replay_clock() {
        let at = parse_iso_micros("2026-11-30T21:31:05.123Z").unwrap();
        assert_eq!(parse_iso_micros("2026-11-30T21:31:05.123+00:00"), Some(at));
        set_replay_clock(at);
        assert_eq!(utcnow_iso(), "2026-11-30T21:31:05.123000+00:00");
        assert_eq!(utc_iso_days_ago(1), "2026-11-29T21:31:05.000000+00:00");
        set_replay_clock(0);
        assert!(utcnow_iso().as_str() > "2026-12-01");
    }

    #[test]
    fn the_systems_clock_is_the_one_rust_reads() {
        let theirs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        assert!(system().abs_diff(theirs) < Duration::from_secs(60));
    }
}
