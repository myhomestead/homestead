//! Timestamps are stored as RFC 3339 strings in UTC with second precision
//! (`2026-10-09T17:30:00Z`). One fixed format means text comparison in SQL
//! orders them correctly, which filters and `order_by` rely on.

use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::OffsetDateTime;

use crate::{Error, Result};

const CANONICAL: &[time::format_description::FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

pub fn now() -> String {
    format(OffsetDateTime::now_utc())
}

fn format(t: OffsetDateTime) -> String {
    t.to_offset(time::UtcOffset::UTC)
        .format(CANONICAL)
        .expect("canonical time format")
}

/// The canonical time `seconds` from now.
pub fn after(seconds: i64) -> String {
    format(OffsetDateTime::now_utc() + time::Duration::seconds(seconds))
}

/// Parses any RFC 3339 timestamp and returns it in the canonical UTC form.
pub fn normalize(input: &str) -> Result<String> {
    let t = OffsetDateTime::parse(input, &Rfc3339)
        .map_err(|_| Error::invalid(format!("\"{input}\" is not an RFC 3339 timestamp")))?;
    Ok(format(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_offsets_to_utc() {
        assert_eq!(
            normalize("2026-10-09T10:30:00-07:00").unwrap(),
            "2026-10-09T17:30:00Z"
        );
    }

    #[test]
    fn rejects_dates_without_times() {
        assert!(normalize("2026-10-09").is_err());
    }
}
