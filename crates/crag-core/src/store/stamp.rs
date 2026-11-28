//! The ledger's one timestamp spelling, and who was in the room.

/// Canonical TEXT timestamp: offset-aware UTC, ISO-8601 with a `T` separator.
///
/// Never SQLite's `datetime('now')`, whose space-separated form sorts BEFORE
/// ISO-T lexically and silently corrupts same-day ordering.
pub fn utcnow_iso() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (secs, nanos) = (now.as_secs() as i64, now.subsec_nanos());
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{:06}+00:00",
        nanos / 1000
    )
}

/// The [`utcnow_iso`] form of the instant `days` before now — a cutoff that
/// compares lexically against stored timestamps.
pub fn utc_iso_days_ago(days: u64) -> String {
    utc_iso_seconds_ago(days * 86_400)
}

/// The [`utcnow_iso`] form of the instant `seconds` before now, to the second.
pub fn utc_iso_seconds_ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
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
