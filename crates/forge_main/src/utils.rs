use std::time::Duration;

use chrono::{DateTime, Local, Utc};

const DATE_AND_TIME: &str = "%Y-%m-%d %H:%M:%S";

/// Humanizes a number to a readable format with B/M/k suffixes.
///
/// # Arguments
/// * `n` - The number to humanize
///
/// # Examples
/// ```ignore
/// assert_eq!(humanize_number(1500), "1.5k");
/// assert_eq!(humanize_number(1500000), "1.5M");
/// assert_eq!(humanize_number(1500000000), "1.5B");
/// assert_eq!(humanize_number(500), "500");
/// ```
pub fn humanize_number(n: usize) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.1}B", n as f64 / 1_000_000_000.0),
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
        n if n >= 1_000 => format!("{:.1}k", n as f64 / 1_000.0),
        _ => n.to_string(),
    }
}

/// Formats a duration in whole seconds, for example `1day 2h 5m`.
///
/// A month counts as 30.44 days and a year as 365.25 days. Units with the value
/// zero are left out and fractions of a second are ignored.
///
/// # Arguments
/// * `duration` - The duration to format
pub fn format_duration(duration: Duration) -> String {
    const UNITS: &[(&str, &str, u64)] = &[
        ("year", "years", 31_557_600),
        ("month", "months", 2_630_016),
        ("day", "days", 86_400),
        ("h", "h", 3_600),
        ("m", "m", 60),
        ("s", "s", 1),
    ];

    let mut rest = duration.as_secs();
    let mut parts = Vec::new();
    for (singular, plural, seconds) in UNITS {
        let value = rest / seconds;
        rest %= seconds;
        match value {
            0 => {}
            1 => parts.push(format!("1{singular}")),
            _ => parts.push(format!("{value}{plural}")),
        }
    }

    if parts.is_empty() {
        "0s".to_string()
    } else {
        parts.join(" ")
    }
}

/// Formats a time with its date in the time zone of the user.
///
/// # Arguments
/// * `time` - The time to format
pub fn format_date_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format(DATE_AND_TIME).to_string()
}

/// Formats start and end in the time zone of the user. The end has a date only
/// if it is on another day.
///
/// # Arguments
/// * `start` - The start of the period
/// * `end` - The end of the period
pub fn format_period(start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    let [start, end] = [start, end].map(|time| time.with_timezone(&Local));
    let is_same_day = start.date_naive() == end.date_naive();
    let end_format = if is_same_day {
        "%H:%M:%S"
    } else {
        DATE_AND_TIME
    };
    format!(
        "{} – {}",
        start.format(DATE_AND_TIME),
        end.format(end_format)
    )
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_format_period() {
        let local = |day, hour| {
            NaiveDate::from_ymd_opt(2026, 12, day)
                .and_then(|date| date.and_hms_opt(hour, 12, 4))
                .unwrap()
                .and_local_timezone(Local)
                .unwrap()
                .to_utc()
        };

        let actual = [local(30, 23), local(31, 1)].map(|end| format_period(local(30, 22), end));

        let expected = [
            "2026-12-30 22:12:04 – 23:12:04",
            "2026-12-30 22:12:04 – 2026-12-31 01:12:04",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_duration() {
        let fixture = [
            0, 1, 59, 60, 3_661, 86_400, 180_300, 2_630_016, 31_557_600, 68_000_000,
        ];

        let actual = fixture.map(|seconds| format_duration(Duration::from_secs(seconds)));

        let expected = [
            "0s",
            "1s",
            "59s",
            "1m",
            "1h 1m 1s",
            "1day",
            "2days 2h 5m",
            "1month",
            "1year",
            "2years 1month 26days 2h 19m 44s",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_duration_ignores_fractions() {
        let actual = format_duration(Duration::from_millis(1_900));
        let expected = "1s";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_humanize_number_billions() {
        let actual = humanize_number(1_500_000_000);
        let expected = "1.5B";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_humanize_number_millions() {
        let actual = humanize_number(2_300_000);
        let expected = "2.3M";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_humanize_number_thousands() {
        let actual = humanize_number(4_500);
        let expected = "4.5k";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_humanize_number_small() {
        let actual = humanize_number(999);
        let expected = "999";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_humanize_number_zero() {
        let actual = humanize_number(0);
        let expected = "0";
        assert_eq!(actual, expected);
    }
}
