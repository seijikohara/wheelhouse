//! The time since an event, for people.

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::object::time;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const YEAR: i64 = 365 * DAY;

/// The clocks of the Mac and of the cluster differ by a few seconds. `kubectl`
/// shows a time that lies less than two seconds in the future as now.
const CLOCK_DIFFERENCE: i64 = 2;

/// Returns the time since the creation of an object.
pub fn age(object: &Value, now: Timestamp) -> Option<SignedDuration> {
    time(&object["metadata"]["creationTimestamp"]).map(|created| now.duration_since(created))
}

/// Formats a duration in the notation of `kubectl get`, such as `3d4h`.
pub fn short_duration(duration: SignedDuration) -> String {
    let seconds = duration.as_secs();
    if seconds <= -CLOCK_DIFFERENCE {
        return "<invalid>".to_owned();
    }
    let seconds = seconds.max(0);
    // The second unit appears only while it matters.
    let (large, small) = match seconds {
        ..120 => return format!("{seconds}s"),
        120..600 => ((MINUTE, "m"), Some((1, "s"))),
        600..10_800 => ((MINUTE, "m"), None),
        10_800..28_800 => ((HOUR, "h"), Some((MINUTE, "m"))),
        28_800..172_800 => ((HOUR, "h"), None),
        172_800..691_200 => ((DAY, "d"), Some((HOUR, "h"))),
        _ if seconds < 2 * YEAR => ((DAY, "d"), None),
        _ if seconds < 8 * YEAR => ((YEAR, "y"), Some((DAY, "d"))),
        _ => ((YEAR, "y"), None),
    };
    let mut text = format!("{}{}", seconds / large.0, large.1);
    if let Some((unit, name)) = small {
        let rest = seconds % large.0 / unit;
        if rest > 0 {
            text.push_str(&format!("{rest}{name}"));
        }
    }
    text
}

/// Formats a duration in words with one unit, such as `3 days`.
pub fn long_duration(duration: SignedDuration) -> String {
    let seconds = duration.as_secs().max(0);
    let (number, unit) = match seconds {
        ..MINUTE => (seconds, "second"),
        MINUTE..HOUR => (seconds / MINUTE, "minute"),
        HOUR..DAY => (seconds / HOUR, "hour"),
        DAY..YEAR => (seconds / DAY, "day"),
        _ => (seconds / YEAR, "year"),
    };
    count(number, unit)
}

/// Returns a number with its noun, such as `1 pod` and `2 pods`.
pub(crate) fn count(number: i64, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

/// Returns the number of items with their noun.
pub(crate) fn count_of(number: usize, noun: &str) -> String {
    count(i64::try_from(number).unwrap_or(i64::MAX), noun)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_short_form_equals_that_of_kubectl() {
        // The limits come from the function `HumanDuration` in Kubernetes.
        for (seconds, expected) in [
            (-3, "<invalid>"),
            (-1, "0s"),
            (0, "0s"),
            (70, "70s"),
            (119, "119s"),
            (120, "2m"),
            (190, "3m10s"),
            (599, "9m59s"),
            (10 * MINUTE, "10m"),
            (179 * MINUTE, "179m"),
            (3 * HOUR, "3h"),
            (3 * HOUR + 5 * MINUTE + 30, "3h5m"),
            (8 * HOUR, "8h"),
            (47 * HOUR, "47h"),
            (48 * HOUR, "2d"),
            (3 * DAY + 4 * HOUR, "3d4h"),
            (8 * DAY - 1, "7d23h"),
            (8 * DAY, "8d"),
            (2 * YEAR - 1, "729d"),
            (2 * YEAR, "2y"),
            (2 * YEAR + DAY, "2y1d"),
            (8 * YEAR + DAY, "8y"),
        ] {
            assert_eq!(short_duration(SignedDuration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn the_long_form_has_one_unit() {
        for (seconds, expected) in [
            (-5, "0 seconds"),
            (1, "1 second"),
            (59, "59 seconds"),
            (60, "1 minute"),
            (DAY - 1, "23 hours"),
            (3 * DAY, "3 days"),
            (400 * DAY, "1 year"),
        ] {
            assert_eq!(long_duration(SignedDuration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn the_age_needs_a_valid_time_of_creation() {
        let now = "2026-12-30T12:00:00Z".parse().unwrap();
        let object = |time: &str| json!({"metadata": {"creationTimestamp": time}});
        assert_eq!(
            age(&object("2026-12-30T11:00:00Z"), now),
            Some(SignedDuration::from_hours(1))
        );
        assert_eq!(age(&object("yesterday"), now), None);
        assert_eq!(age(&json!({}), now), None);
    }
}
