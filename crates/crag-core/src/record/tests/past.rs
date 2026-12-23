//! What stood in a core on a day, from the entries there are now.

use super::*;
use crate::record::past::{as_of, subjects, without_subject};
use crate::store::stamp;

fn micros(day: &str) -> u64 {
    stamp::parse_iso_micros(&format!("{day}T12:00:00Z")).unwrap()
}

/// Saves a note that is from this day.
fn on(m: &Machine, day: &str, subject: &str, story: &str) -> Id {
    let id = m.save_unsigned(subject, story, &[]);
    let sql = "UPDATE insights SET created_at = ?2 WHERE id = ?1";
    m.conn
        .execute(sql, params![id, format!("{day}T10:00:00Z")])
        .unwrap();
    m.sign(id)
}

/// The words that stood on a subject at noon of a day.
fn stood(m: &Machine, day: &str, subject: &str) -> Vec<String> {
    let past = as_of(&m.conn, m.core, micros(day)).unwrap();
    let heads = crate::subject::heads(&past.conn, past.core, Some("p"), subject).unwrap();
    let words = "SELECT content FROM insights WHERE id = ?1";
    let words = |id: i64| past.conn.query_row(words, [id], |r| r.get(0)).unwrap();
    heads.into_iter().map(words).collect()
}

#[test]
fn what_stood_on_a_day_is_what_had_been_saved_by_then() {
    let m = Machine::new("laptop", 1);
    let first = on(&m, "2026-03-02", "refunds", "Refunds take 14 days.");
    on(&m, "2026-03-09", "refunds", "Refunds take 30 days.");
    // Signed last, and from before the second.
    on(&m, "2026-03-03", "taxes", "Prices include tax.");
    let late = on(&m, "2026-03-10", "secret", "The code is 4471.");
    m.delete(late);

    assert_eq!(
        stood(&m, "2026-03-06", "refunds"),
        ["Refunds take 14 days."]
    );
    assert_eq!(stood(&m, "2026-03-06", "taxes"), ["Prices include tax."]);
    assert_eq!(
        stood(&m, "2026-03-09", "refunds"),
        ["Refunds take 30 days."]
    );
    assert_eq!(stood(&m, "2026-03-02", "taxes"), [] as [&str; 0]);
    let past = as_of(&m.conn, m.core, micros("2026-03-10")).unwrap();
    let named = subjects(&past.conn, past.core).unwrap();
    let named: Vec<&str> = named.iter().map(|(_, subject)| subject.as_str()).collect();
    assert_eq!(
        named,
        ["refunds", "taxes"],
        "erased words are gone for every day"
    );
    assert_eq!(without_subject(&past.conn, past.core).unwrap(), 0);
    assert_eq!(note_named(&m.conn, &first).unwrap(), Some(1));

    let refused = as_of(&m.conn, m.core, micros("2026-03-01")).err().unwrap();
    assert!(refused
        .to_string()
        .contains("nothing in acme/backend is from then"));
    assert_eq!(
        stood(&m, "2027-01-01", "refunds"),
        ["Refunds take 30 days."]
    );
}

/// Ben's clock is two days ahead, and Ana answered his note. Hers does not count without
/// his, and his was not there yet.
#[test]
fn a_note_from_later_that_an_earlier_one_was_written_over_does_not_stand() {
    let ana = Machine::new("laptop", 1);
    let ben = Machine::new("desktop", 2);
    ana.let_in(public(2), "ben", Role::Writer);
    ben.pull(&ana);
    let ahead = on(&ben, "2026-03-08", "refunds", "Refunds take 14 days.");
    ana.pull(&ben);
    let hers = on(&ana, "2026-03-06", "refunds", "Refunds take 30 days.");
    assert!(
        header_of(&ana.conn, enter::entry_number(&ana, ana.number(hers)))
            .unwrap()
            .parents
            .contains(&ahead)
    );
    assert_eq!(
        stood(&ana, "2026-03-06", "refunds"),
        ["Refunds take 30 days."]
    );
}
