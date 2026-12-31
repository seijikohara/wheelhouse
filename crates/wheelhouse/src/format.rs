//! Texts for numbers, times, amounts, and paths.

use std::path::{MAIN_SEPARATOR, Path};

use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use wheelhouse_insight::{long_duration, short_duration};

const KIBIBYTE: f64 = 1024.0;

/// Returns the time since `time` in the notation of `kubectl`, such as "3d4h".
pub fn age(time: Option<Timestamp>, now: Timestamp) -> String {
    time.map(|time| short_duration(elapsed(time, now)))
        .unwrap_or_default()
}

/// Returns the time since `time` in words, such as "3 days ago".
pub fn ago(time: Timestamp, now: Timestamp) -> String {
    let distance = elapsed(time, now);
    if distance < SignedDuration::from_secs(5) {
        "now".to_owned()
    } else {
        format!("{} ago", long_duration(distance))
    }
}

/// Returns a time span in words, such as "3 minutes".
pub fn duration(duration: SignedDuration) -> String {
    long_duration(duration)
}

/// The clocks of two computers can differ, so the result is never negative.
fn elapsed(time: Timestamp, now: Timestamp) -> SignedDuration {
    now.duration_since(time).max(SignedDuration::ZERO)
}

/// Returns the time of the day, such as "14:05".
pub fn time_of_day(time: Timestamp) -> String {
    local("%H:%M", time)
}

/// Returns the time of a line of a log, such as "14:05:09.120".
pub fn log_time(time: Timestamp) -> String {
    local("%H:%M:%S%.3f", time)
}

/// Returns the complete date and time, such as "12 March 2026, 14:05".
pub fn date_time(time: Timestamp) -> String {
    local("%-d %B %Y, %H:%M", time)
}

fn local(format: &str, time: Timestamp) -> String {
    time.to_zoned_datetime(TimeZone::system())
        .strftime(format)
        .to_string()
}

/// Returns a number with its noun, such as "1 file" or "2 files".
pub fn count(number: usize, noun: &str) -> String {
    let digits = digits(number);
    if number == 1 {
        format!("{digits} {noun}")
    } else {
        format!("{digits} {}", plural(noun))
    }
}

/// Returns the plural of a noun or of the name of a type, such as "Ingresses".
pub fn plural(noun: &str) -> String {
    match noun.strip_suffix('y') {
        // A vowel before the last letter keeps the letter, as in "days".
        Some(stem) if !stem.ends_with(['a', 'e', 'o', 'u']) => format!("{stem}ies"),
        // Such as "Endpoints", which is already a plural.
        _ if noun.ends_with("points") => noun.to_owned(),
        _ if noun.ends_with(['s', 'x']) || noun.ends_with("ch") => format!("{noun}es"),
        _ => format!("{noun}s"),
    }
}

/// Returns a number with a separator between the thousands.
pub fn digits(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (position, digit) in digits.chars().enumerate() {
        if position > 0 && (digits.len() - position).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// Returns an amount of processor time, such as "120m" or "1.5".
pub fn cpu(millis: u64) -> String {
    if millis < 1_000 {
        format!("{millis}m")
    } else {
        let text = format!("{:.2}", millis as f64 / 1_000.0);
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Returns a number of bytes, such as "128 MiB" or "1.5 GiB".
pub fn bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    // A value below 10 has one decimal place.
    let round = |amount: f64| match (amount * 10.0).round() / 10.0 {
        tenths if tenths < 10.0 => tenths,
        _ => amount.round(),
    };
    let mut amount = bytes as f64;
    let mut unit = 0;
    // The rounded value decides, because 1023.9 MiB is 1 GiB.
    while round(amount) >= KIBIBYTE && unit + 1 < UNITS.len() {
        amount /= KIBIBYTE;
        unit += 1;
    }
    // The notation of a number leaves out ".0".
    format!("{} {}", round(amount), UNITS[unit])
}

/// Returns a path with `~` instead of the home folder.
pub fn path(path: &Path) -> String {
    std::env::home_dir()
        .and_then(|home| {
            let rest = path.strip_prefix(home).ok()?;
            Some(if rest.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                format!("~{MAIN_SEPARATOR}{}", rest.display())
            })
        })
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_distances() {
        let now: Timestamp = "2026-12-31T12:00:00Z".parse().unwrap();
        let before = |seconds| now - SignedDuration::from_secs(seconds);
        assert_eq!(ago(before(2), now), "now");
        assert_eq!(ago(before(-30), now), "now");
        assert_eq!(ago(before(3 * 24 * 3_600), now), "3 days ago");
        assert_eq!(age(Some(before(90 * 60)), now), "90m");
        assert_eq!(age(None, now), "");
    }

    #[test]
    fn numbers_have_a_noun() {
        assert_eq!(count(0, "problem"), "0 problems");
        assert_eq!(count(1, "pod"), "1 pod");
        assert_eq!(count(12_345, "pod"), "12,345 pods");
        assert_eq!(count(3, "day"), "3 days");
        assert_eq!(count(3, "match"), "3 matches");
        assert_eq!(plural("Ingress"), "Ingresses");
        assert_eq!(plural("NetworkPolicy"), "NetworkPolicies");
        assert_eq!(plural("Endpoints"), "Endpoints");
        assert_eq!(digits(1_234_567), "1,234,567");
    }

    #[test]
    fn amounts_have_a_unit() {
        assert_eq!(cpu(0), "0m");
        assert_eq!(cpu(999), "999m");
        assert_eq!(cpu(1_000), "1");
        assert_eq!(cpu(1_250), "1.25");
        assert_eq!(bytes(1_023), "1023 B");
        assert_eq!(bytes(128 << 20), "128 MiB");
        assert_eq!(bytes(3 << 29), "1.5 GiB");
        assert_eq!(bytes(1 << 30), "1 GiB");
        // 9.96 GiB and 1.97 GiB need a rounded value without a decimal place.
        assert_eq!(bytes(10_694_468_567), "10 GiB");
        assert_eq!(bytes(2_115_271_393), "2 GiB");
        assert_eq!(bytes((1 << 30) - 1), "1 GiB");
    }

    #[test]
    fn the_home_folder_is_short() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(path(&home), "~");
        assert_eq!(path(&home.join("work/config")), "~/work/config");
        assert_eq!(path(Path::new("/tmp")), "/tmp");
    }
}
