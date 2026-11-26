// SPDX-License-Identifier: Apache-2.0

use std::str::FromStr;

use jiff::{
    Timestamp,
    civil::{Date, DateTime, Time},
    tz::TimeZone,
};

/// Date/time unit used by offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeUnit {
    /// Seconds.
    Seconds,
    /// Minutes.
    Minutes,
    /// Hours.
    Hours,
    /// Days.
    Days,
    /// Months.
    Months,
    /// Years.
    Years,
}

impl DateTimeUnit {
    /// Returns the Rmock name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seconds => "SECONDS",
            Self::Minutes => "MINUTES",
            Self::Hours => "HOURS",
            Self::Days => "DAYS",
            Self::Months => "MONTHS",
            Self::Years => "YEARS",
        }
    }

    /// Parses a Rmock date-time unit.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "SECONDS" | "SECOND" => Some(Self::Seconds),
            "MINUTES" | "MINUTE" => Some(Self::Minutes),
            "HOURS" | "HOUR" => Some(Self::Hours),
            "DAYS" | "DAY" => Some(Self::Days),
            "MONTHS" | "MONTH" => Some(Self::Months),
            "YEARS" | "YEAR" => Some(Self::Years),
            _ => None,
        }
    }
}

/// Supported date/time truncations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeTruncation {
    /// Start of the minute.
    FirstSecondOfMinute,
    /// Start of the hour.
    FirstMinuteOfHour,
    /// Start of the day.
    FirstHourOfDay,
    /// First day of the month.
    FirstDayOfMonth,
    /// First day of the next month.
    FirstDayOfNextMonth,
    /// Last day of the month.
    LastDayOfMonth,
    /// First day of the year.
    FirstDayOfYear,
    /// First day of the next year.
    FirstDayOfNextYear,
    /// Last day of the year.
    LastDayOfYear,
}

impl DateTimeTruncation {
    /// Returns the Rmock name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstSecondOfMinute => "FIRST_SECOND_OF_MINUTE",
            Self::FirstMinuteOfHour => "FIRST_MINUTE_OF_HOUR",
            Self::FirstHourOfDay => "FIRST_HOUR_OF_DAY",
            Self::FirstDayOfMonth => "FIRST_DAY_OF_MONTH",
            Self::FirstDayOfNextMonth => "FIRST_DAY_OF_NEXT_MONTH",
            Self::LastDayOfMonth => "LAST_DAY_OF_MONTH",
            Self::FirstDayOfYear => "FIRST_DAY_OF_YEAR",
            Self::FirstDayOfNextYear => "FIRST_DAY_OF_NEXT_YEAR",
            Self::LastDayOfYear => "LAST_DAY_OF_YEAR",
        }
    }

    /// Parses a Rmock truncation name.
    pub fn parse(value: &str) -> Option<Self> {
        let normalised = value.trim().to_ascii_uppercase().replace(' ', "_");
        match normalised.as_str() {
            "FIRST_SECOND_OF_MINUTE" => Some(Self::FirstSecondOfMinute),
            "FIRST_MINUTE_OF_HOUR" => Some(Self::FirstMinuteOfHour),
            "FIRST_HOUR_OF_DAY" => Some(Self::FirstHourOfDay),
            "FIRST_DAY_OF_MONTH" => Some(Self::FirstDayOfMonth),
            "FIRST_DAY_OF_NEXT_MONTH" => Some(Self::FirstDayOfNextMonth),
            "LAST_DAY_OF_MONTH" => Some(Self::LastDayOfMonth),
            "FIRST_DAY_OF_YEAR" => Some(Self::FirstDayOfYear),
            "FIRST_DAY_OF_NEXT_YEAR" => Some(Self::FirstDayOfNextYear),
            "LAST_DAY_OF_YEAR" => Some(Self::LastDayOfYear),
            _ => None,
        }
    }
}

/// Options shared by date/time patterns.
#[derive(Clone, Debug, Default)]
pub struct DateTimeOptions {
    /// Format used to parse the actual value.
    pub actual_format: Option<String>,
    /// Truncation applied to the expected value.
    pub truncate_expected: Option<DateTimeTruncation>,
    /// Truncation applied to the actual value.
    pub truncate_actual: Option<DateTimeTruncation>,
    /// Apply truncation after the expected offset.
    pub apply_truncation_last: bool,
    /// Expected offset amount.
    pub expected_offset: Option<i64>,
    /// Expected offset unit.
    pub expected_offset_unit: Option<DateTimeUnit>,
}

/// Date/time comparison kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeKind {
    /// Actual is before expected.
    Before,
    /// Actual is after expected.
    After,
    /// Actual equals expected.
    Equal,
}

/// Compares two date/time strings.
pub fn match_datetime(
    kind: DateTimeKind,
    expected_spec: &str,
    actual: &str,
    options: &DateTimeOptions,
) -> bool {
    let Some(expected) = parse_datetime(expected_spec, None) else {
        return false;
    };
    let Some(actual) = parse_datetime(actual, options.actual_format.as_deref()) else {
        return false;
    };

    let (expected, actual) = if options.apply_truncation_last {
        let expected = apply_offset(expected, options);
        let expected = options
            .truncate_expected
            .and_then(|truncation| truncate(expected, truncation))
            .unwrap_or(expected);
        let actual = options
            .truncate_actual
            .and_then(|truncation| truncate(actual, truncation))
            .unwrap_or(actual);
        (expected, actual)
    } else {
        let expected = options
            .truncate_expected
            .and_then(|truncation| truncate(expected, truncation))
            .unwrap_or(expected);
        let actual = options
            .truncate_actual
            .and_then(|truncation| truncate(actual, truncation))
            .unwrap_or(actual);
        (apply_offset(expected, options), actual)
    };

    match kind {
        DateTimeKind::Before => actual < expected,
        DateTimeKind::After => actual > expected,
        DateTimeKind::Equal => actual == expected,
    }
}

fn apply_offset(timestamp: Timestamp, options: &DateTimeOptions) -> Timestamp {
    let Some(amount) = options.expected_offset else {
        return timestamp;
    };
    let multiplier = match options.expected_offset_unit {
        Some(DateTimeUnit::Seconds) => 1,
        Some(DateTimeUnit::Minutes) => 60,
        Some(DateTimeUnit::Hours) => 3_600,
        Some(DateTimeUnit::Days) => 86_400,
        Some(DateTimeUnit::Months) => 30 * 86_400,
        Some(DateTimeUnit::Years) => 365 * 86_400,
        None => 1,
    };
    let Some(seconds) = amount.checked_mul(multiplier) else {
        return timestamp;
    };
    let Some(seconds) = timestamp.as_second().checked_add(seconds) else {
        return timestamp;
    };
    Timestamp::from_second(seconds).unwrap_or(timestamp)
}

fn truncate(timestamp: Timestamp, truncation: DateTimeTruncation) -> Option<Timestamp> {
    let datetime = timestamp.to_zoned(TimeZone::UTC).datetime();
    let date = datetime.date();
    let truncated = match truncation {
        DateTimeTruncation::FirstSecondOfMinute => DateTime::from_parts(
            date,
            Time::new(datetime.hour(), datetime.minute(), 0, 0).ok()?,
        ),
        DateTimeTruncation::FirstMinuteOfHour => {
            DateTime::from_parts(date, Time::new(datetime.hour(), 0, 0, 0).ok()?)
        }
        DateTimeTruncation::FirstHourOfDay => DateTime::from_parts(date, Time::MIN),
        DateTimeTruncation::FirstDayOfMonth => {
            DateTime::from_parts(date.first_of_month(), Time::MIN)
        }
        DateTimeTruncation::FirstDayOfNextMonth => {
            DateTime::from_parts(date.last_of_month().tomorrow().ok()?, Time::MIN)
        }
        DateTimeTruncation::LastDayOfMonth => DateTime::from_parts(date.last_of_month(), Time::MIN),
        DateTimeTruncation::FirstDayOfYear => DateTime::from_parts(date.first_of_year(), Time::MIN),
        DateTimeTruncation::FirstDayOfNextYear => {
            DateTime::from_parts(date.last_of_year().tomorrow().ok()?, Time::MIN)
        }
        DateTimeTruncation::LastDayOfYear => DateTime::from_parts(date.last_of_year(), Time::MIN),
    };
    Some(truncated.to_zoned(TimeZone::UTC).ok()?.timestamp())
}

fn parse_datetime(value: &str, format: Option<&str>) -> Option<Timestamp> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if let Some(format) = format.filter(|format| !format.is_empty() && *format != "ISO_8601") {
        let format = java_to_strftime(format);
        if format.contains("%:z") || format.contains("%z") || format.contains("%Z") {
            return Timestamp::strptime(&format, value).ok();
        }
        return DateTime::strptime(&format, value)
            .ok()
            .and_then(|datetime| datetime.to_zoned(TimeZone::UTC).ok())
            .map(|zoned| zoned.timestamp());
    }

    if let Ok(timestamp) = Timestamp::from_str(value) {
        return Some(timestamp);
    }
    if let Ok(datetime) = DateTime::from_str(value) {
        return datetime
            .to_zoned(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }
    if let Ok(date) = Date::from_str(value) {
        return date
            .to_datetime(Time::MIN)
            .to_zoned(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }

    Timestamp::strptime("%a, %d %b %Y %H:%M:%S GMT", value).ok()
}

fn java_to_strftime(format: &str) -> String {
    let mut output = String::new();
    let mut chars = format.chars().peekable();

    while let Some(character) = chars.next() {
        if character == '\'' {
            let mut literal = String::new();
            for next in chars.by_ref() {
                if next == '\'' {
                    break;
                }
                literal.push(next);
            }
            output.push_str(&literal);
            continue;
        }

        let remaining: String = std::iter::once(character).chain(chars.clone()).collect();
        let mut matched = false;
        for (java, strftime) in [
            ("yyyy", "%Y"),
            ("yy", "%y"),
            ("MMMM", "%B"),
            ("MMM", "%b"),
            ("MM", "%m"),
            ("dd", "%d"),
            ("EEE", "%a"),
            ("HH", "%H"),
            ("hh", "%I"),
            ("mm", "%M"),
            ("ss", "%S"),
            ("SSS", "%3f"),
            ("XXX", "%:z"),
            ("XX", "%z"),
            ("X", "%z"),
            ("Z", "%z"),
            ("a", "%p"),
        ] {
            if remaining.starts_with(java) {
                output.push_str(strftime);
                for _ in 1..java.chars().count() {
                    chars.next();
                }
                matched = true;
                break;
            }
        }
        if !matched {
            output.push(character);
        }
    }

    output
}

#[cfg(test)]
mod tests {
    use super::{
        DateTimeKind, DateTimeOptions, DateTimeTruncation, DateTimeUnit, java_to_strftime,
        match_datetime,
    };

    #[test]
    fn parses_iso_and_simple_dates() {
        let options = DateTimeOptions::default();
        assert!(match_datetime(
            DateTimeKind::Equal,
            "2024-01-01T10:00:00Z",
            "2024-01-01T10:00:00Z",
            &options
        ));
        assert!(!match_datetime(
            DateTimeKind::Equal,
            "2024-01-01T10:00:00Z",
            "2024-01-01T10:00:01Z",
            &options
        ));
    }

    #[test]
    fn supports_custom_formats_and_truncation() {
        let options = DateTimeOptions {
            actual_format: Some("yyyy-MM-dd HH:mm:ss".to_owned()),
            truncate_actual: Some(DateTimeTruncation::FirstHourOfDay),
            ..DateTimeOptions::default()
        };
        assert!(match_datetime(
            DateTimeKind::Equal,
            "2024-01-01T00:00:00Z",
            "2024-01-01 23:59:59",
            &options
        ));
    }

    #[test]
    fn supports_expected_offsets() {
        let options = DateTimeOptions {
            expected_offset: Some(1),
            expected_offset_unit: Some(DateTimeUnit::Days),
            ..DateTimeOptions::default()
        };
        assert!(match_datetime(
            DateTimeKind::Equal,
            "2024-01-01T00:00:00Z",
            "2024-01-02T00:00:00Z",
            &options
        ));
    }

    #[test]
    fn converts_java_formats() {
        assert_eq!(
            java_to_strftime("yyyy-MM-dd'T'HH:mm:ssXXX"),
            "%Y-%m-%dT%H:%M:%S%:z"
        );
    }
}
