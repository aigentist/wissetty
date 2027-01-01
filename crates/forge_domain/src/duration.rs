use std::time::Duration;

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

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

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
}
