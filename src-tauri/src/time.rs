//! Shop timestamps are Asia/Kolkata civil time stored as `YYYY-MM-DDTHH:MM:SS`
//! with no offset suffix. India has had no DST since 1945, so a fixed +05:30
//! offset is exact.

use chrono::{Datelike, FixedOffset, NaiveDateTime, Utc};

pub const TIMESTAMP_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";

const KOLKATA_OFFSET_SECS: i32 = 5 * 3600 + 30 * 60;

pub fn kolkata_offset() -> FixedOffset {
    FixedOffset::east_opt(KOLKATA_OFFSET_SECS).expect("+05:30 is a valid offset")
}

pub fn now_kolkata() -> String {
    Utc::now()
        .with_timezone(&kolkata_offset())
        .format(TIMESTAMP_FORMAT)
        .to_string()
}

/// Accepts only the exact stored form, e.g. `2026-12-22T10:33:00`.
pub fn is_valid_timestamp(value: &str) -> bool {
    NaiveDateTime::parse_from_str(value, TIMESTAMP_FORMAT)
        .map(|parsed| parsed.format(TIMESTAMP_FORMAT).to_string() == value)
        .unwrap_or(false)
}

/// Indian financial year (1 April – 31 March) containing a stored timestamp,
/// labelled like `2026-27`.
pub fn financial_year_label(timestamp: &str) -> Option<String> {
    let parsed = NaiveDateTime::parse_from_str(timestamp, TIMESTAMP_FORMAT).ok()?;
    let year = parsed.year();
    let start = if parsed.month() >= 4 { year } else { year - 1 };
    Some(format!("{start}-{:02}", (start + 1) % 100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn financial_year_turns_over_on_1_april() {
        assert_eq!(financial_year_label("2027-03-31T23:59:59").as_deref(), Some("2026-27"));
        assert_eq!(financial_year_label("2027-04-01T00:00:00").as_deref(), Some("2027-28"));
        assert_eq!(financial_year_label("2026-12-22T10:33:00").as_deref(), Some("2026-27"));
        assert_eq!(financial_year_label("2099-05-01T00:00:00").as_deref(), Some("2099-00"));
        assert_eq!(financial_year_label("not a time"), None);
    }

    #[test]
    fn now_is_in_stored_form() {
        assert!(is_valid_timestamp(&now_kolkata()));
    }

    #[test]
    fn rejects_other_forms() {
        assert!(is_valid_timestamp("2026-12-22T10:33:00"));
        assert!(!is_valid_timestamp("2026-12-22 10:33:00"));
        assert!(!is_valid_timestamp("2026-12-22T10:33:00+05:30"));
        assert!(!is_valid_timestamp("2026-12-22T10:33"));
        assert!(!is_valid_timestamp("2026-02-30T10:33:00"));
    }
}
