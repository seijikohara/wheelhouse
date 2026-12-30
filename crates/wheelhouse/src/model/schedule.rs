//! The next start of a CronJob.

use jiff::{ToSpan as _, ZonedDateTime, civil::DateTime, tz::TimeZone};

/// The number of days to search. A schedule for 29 February needs up to eight years.
const SEARCHED_DAYS: usize = 366 * 8;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// The allowed values of the five fields of a schedule.
struct Schedule {
    minutes: Vec<i8>,
    hours: Vec<i8>,
    days: Vec<i8>,
    months: Vec<i8>,
    /// The days of the week from Sunday.
    weekdays: Vec<i8>,
    /// Whether one of the two fields for the day is enough. This is the case if both
    /// of them have a restriction.
    is_either_day: bool,
}

impl Schedule {
    fn parse(text: &str) -> Option<Self> {
        let text = match text.trim() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            text => text,
        };
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minutes, hours, days, months, weekdays] = fields.as_slice() else {
            return None;
        };
        let has_limit = |field: &str| !field.starts_with(['*', '?']);
        let mut weekdays_of_field = values(weekdays, 0, 7, &DAYS, 0)?;
        if weekdays_of_field.contains(&7) {
            weekdays_of_field.push(0);
        }
        Some(Self {
            minutes: values(minutes, 0, 59, &[], 0)?,
            hours: values(hours, 0, 23, &[], 0)?,
            days: values(days, 1, 31, &[], 0)?,
            months: values(months, 1, 12, &MONTHS, 1)?,
            weekdays: weekdays_of_field,
            is_either_day: has_limit(days) && has_limit(weekdays),
        })
    }

    fn has_day(&self, time: DateTime) -> bool {
        let is_day = self.days.contains(&time.day());
        let weekday = time.weekday().to_sunday_zero_offset();
        let is_weekday = self.weekdays.contains(&weekday);
        let is_match = if self.is_either_day {
            is_day || is_weekday
        } else {
            is_day && is_weekday
        };
        is_match && self.months.contains(&time.month())
    }
}

/// Reads a field, such as `1-5,10/15`. `names` replace the numbers from `first_name`.
fn values(field: &str, first: i8, last: i8, names: &[&str], first_name: i8) -> Option<Vec<i8>> {
    let number = |text: &str| -> Option<i8> {
        let text = text.to_lowercase();
        let name = names.iter().position(|name| *name == text);
        let number = match name {
            Some(position) => i8::try_from(position).ok()? + first_name,
            None => text.parse().ok()?,
        };
        (first..=last).contains(&number).then_some(number)
    };
    let mut values = Vec::new();
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(step.parse::<usize>().ok()?)),
            None => (part, None),
        };
        let (start, end) = match range.split_once('-') {
            Some((start, end)) => (number(start)?, number(end)?),
            None if matches!(range, "*" | "?") => (first, last),
            // `10/15` counts from 10 to the end.
            None if step.is_some() => (number(range)?, last),
            None => (number(range)?, number(range)?),
        };
        let step = step.unwrap_or(1);
        if step == 0 || start > end {
            return None;
        }
        values.extend((start..=end).step_by(step));
    }
    Some(values)
}

/// Returns the next start after `now`. `zone` is the time zone of the CronJob.
/// Without one, the cluster uses its own zone, which is almost always UTC.
pub fn next_start(
    schedule: &str,
    zone: Option<&str>,
    now: jiff::Timestamp,
) -> Option<ZonedDateTime> {
    let zone = match zone {
        Some(name) => TimeZone::get(name).ok()?,
        None => TimeZone::UTC,
    };
    let schedule = Schedule::parse(schedule)?;
    let now = now.to_zoned_datetime(zone.clone());
    let mut day = now.date();
    for _ in 0..SEARCHED_DAYS {
        if schedule.has_day(day.into()) {
            for hour in 0..24 {
                if !schedule.hours.contains(&hour) {
                    continue;
                }
                for minute in 0..60 {
                    if !schedule.minutes.contains(&minute) {
                        continue;
                    }
                    let time = day
                        .at(hour, minute, 0, 0)
                        .to_zoned_datetime(zone.clone())
                        .ok()?;
                    if time > now {
                        return Some(time);
                    }
                }
            }
        }
        day = day.checked_add(1.day()).ok()?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(schedule: &str, zone: Option<&str>) -> Option<String> {
        // A Thursday.
        let now = "2026-03-12T10:07:30Z".parse().unwrap();
        let next = next_start(schedule, zone, now)?;
        Some(next.strftime("%a %Y-%m-%d %H:%M").to_string())
    }

    #[test]
    fn a_schedule_has_a_next_start() {
        let expect = |schedule: &str, expected: &str| {
            assert_eq!(
                next(schedule, None).as_deref(),
                Some(expected),
                "{schedule}"
            );
        };
        expect("*/15 * * * *", "Thu 2026-03-12 10:15");
        expect("0 3 * * *", "Fri 2026-03-13 03:00");
        expect("30 9 * * MON-FRI", "Fri 2026-03-13 09:30");
        expect("0 0 1 jan *", "Fri 2027-01-01 00:00");
        expect("0 12 * * 7", "Sun 2026-03-15 12:00");
        expect("@hourly", "Thu 2026-03-12 11:00");
        expect("5/20 10 * * *", "Thu 2026-03-12 10:25");
        // The first of the month, or a Saturday.
        expect("0 0 1 * 6", "Sat 2026-03-14 00:00");
        expect("0 0 29 2 *", "Tue 2028-02-29 00:00");
    }

    #[test]
    fn the_time_zone_of_the_job_counts() {
        assert_eq!(
            next("0 20 * * *", Some("Asia/Tokyo")).as_deref(),
            Some("Thu 2026-03-12 20:00")
        );
        assert_eq!(next("0 20 * * *", Some("Moon/Base")), None);
    }

    #[test]
    fn an_invalid_schedule_has_no_start() {
        for schedule in ["", "* * * *", "60 * * * *", "*/0 * * * *", "5-1 * * * *"] {
            assert_eq!(next(schedule, None), None, "{schedule}");
        }
    }
}
