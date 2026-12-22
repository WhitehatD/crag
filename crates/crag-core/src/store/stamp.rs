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
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Microseconds since the epoch of an ISO-8601 UTC instant such as
/// `2026-11-30T21:31:05.123Z` or `2026-11-30T21:31:05+00:00`.
pub fn parse_iso_micros(s: &str) -> Option<u64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, mo, da): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let time = rest.trim_end_matches('Z');
    let time = time.split(['+']).next()?;
    let time = if time.len() > 8 && time[8..].contains('-') {
        &time[..time[8..].find('-')? + 8]
    } else {
        time
    };
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':');
    let (h, mi, se): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let micros: i64 = format!("{:0<6}", &frac[..frac.len().min(6)]).parse().ok()?;
    let (yy, mm) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + se;
    u64::try_from(secs * 1_000_000 + micros).ok()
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
}
