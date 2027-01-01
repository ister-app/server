//! Moments as clients read them.

use chrono::{DateTime, SecondsFormat, Utc};

/// `2027-01-01T10:00:00Z`, with a fraction of three, six or nine digits when there is one:
/// the form every timestamp of the API has always had.
pub fn instant(moment: DateTime<Utc>) -> String {
    let nanos = moment.timestamp_subsec_nanos();
    let format = if nanos == 0 {
        SecondsFormat::Secs
    } else if nanos % 1_000_000 == 0 {
        SecondsFormat::Millis
    } else if nanos % 1_000 == 0 {
        SecondsFormat::Micros
    } else {
        SecondsFormat::Nanos
    };
    moment.to_rfc3339_opts(format, true)
}

/// For a field that is a string of a moment that may be missing: clients have always been
/// sent the word `null` there.
pub fn instant_or_null(moment: Option<DateTime<Utc>>) -> String {
    moment.map_or_else(|| "null".to_string(), instant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn the_fraction_is_as_long_as_it_needs_to_be() {
        let base = Utc.with_ymd_and_hms(2027, 1, 1, 10, 0, 0).unwrap();
        assert_eq!(instant(base), "2027-01-01T10:00:00Z");
        assert_eq!(instant(base + chrono::Duration::milliseconds(120)), "2027-01-01T10:00:00.120Z");
        assert_eq!(instant(base + chrono::Duration::microseconds(120_001)), "2027-01-01T10:00:00.120001Z");
        assert_eq!(instant(base + chrono::Duration::nanoseconds(7)), "2027-01-01T10:00:00.000000007Z");
        assert_eq!(instant_or_null(None), "null");
    }
}
