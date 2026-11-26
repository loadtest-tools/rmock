// SPDX-License-Identifier: Apache-2.0

//! Java `java.time`-compatible date formatting, parsing, offsets and
//! truncation used by the templating helpers.

use std::fmt;

use jiff::{
    Timestamp,
    civil::{Date, DateTime, Time},
    fmt::rfc2822,
    tz::{Offset, TimeZone},
};

/// A date value rendered like Rmock's `RenderableDate`.
#[derive(Clone, Debug)]
pub struct RenderableDate {
    millis: i64,
    format: Option<String>,
    timezone: Option<TimeZone>,
}

impl RenderableDate {
    /// Creates a renderable date from a timestamp.
    pub fn new(timestamp: Timestamp, format: Option<String>, timezone: Option<TimeZone>) -> Self {
        Self {
            millis: timestamp.as_millisecond(),
            format,
            timezone,
        }
    }

    /// Creates a renderable date from Unix milliseconds.
    pub fn from_millis(millis: i64, format: Option<String>, timezone: Option<TimeZone>) -> Self {
        Self {
            millis,
            format,
            timezone,
        }
    }

    /// Returns the timestamp.
    pub fn timestamp(&self) -> Timestamp {
        Timestamp::from_millisecond(self.millis).unwrap_or(Timestamp::UNIX_EPOCH)
    }

    /// Returns the Unix millisecond value.
    pub fn millis(&self) -> i64 {
        self.millis
    }

    /// Returns the configured format.
    pub fn format(&self) -> Option<&str> {
        self.format.as_deref()
    }

    /// Returns the configured timezone.
    pub fn timezone(&self) -> Option<&TimeZone> {
        self.timezone.as_ref()
    }

    /// Formats the value as a string.
    pub fn to_formatted_string(&self) -> Result<String, String> {
        match self.format.as_deref() {
            Some("epoch") => Ok(self.millis.to_string()),
            Some("unix") => Ok((self.millis / 1000).to_string()),
            Some(pattern) => {
                let timezone = self.timezone.clone().unwrap_or(TimeZone::UTC);
                let zoned = self.timestamp().to_zoned(timezone);
                format_java_pattern(&zoned, pattern)
            }
            None => {
                let timezone = self.timezone.clone().unwrap_or(TimeZone::UTC);
                let zoned = self.timestamp().to_zoned(timezone);
                Ok(format_iso8601(&zoned))
            }
        }
    }
}

impl fmt::Display for RenderableDate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.to_formatted_string() {
            Ok(value) => formatter.write_str(&value),
            Err(error) => formatter.write_str(&format!("[ERROR: {error}]")),
        }
    }
}

/// Parses a timezone name or fixed offset.
pub fn parse_timezone(value: &str) -> Result<TimeZone, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("timezone must not be empty".to_owned());
    }
    if trimmed.eq_ignore_ascii_case("UTC")
        || trimmed.eq_ignore_ascii_case("GMT")
        || trimmed.eq_ignore_ascii_case("Z")
    {
        return Ok(TimeZone::UTC);
    }
    if let Ok(timezone) = TimeZone::get(trimmed) {
        return Ok(timezone);
    }
    if let Some(offset) = parse_offset(trimmed) {
        return Ok(offset.to_time_zone());
    }
    Err(format!("unknown timezone '{value}'"))
}

fn parse_offset(value: &str) -> Option<Offset> {
    let value = value.trim();
    let value = value
        .strip_prefix("GMT")
        .or_else(|| value.strip_prefix("UTC"))
        .unwrap_or(value);
    if value.is_empty() || value.eq_ignore_ascii_case("Z") {
        return Some(Offset::UTC);
    }
    let (sign, rest) = match value.as_bytes().first() {
        Some(b'+') => (1, &value[1..]),
        Some(b'-') => (-1, &value[1..]),
        _ => return None,
    };
    let mut parts = rest.split(':');
    let hours: i32 = parts.next()?.parse().ok()?;
    let minutes: i32 = parts.next().unwrap_or("0").parse().ok()?;
    let seconds: i32 = parts.next().unwrap_or("0").parse().ok()?;
    let total = sign * (hours * 3600 + minutes * 60 + seconds);
    Offset::from_seconds(total).ok()
}

/// Formats a zoned date using ISO-8601 with a `Z` suffix for UTC.
pub fn format_iso8601(zoned: &jiff::Zoned) -> String {
    let offset = zoned.offset().seconds();
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        zoned.year(),
        zoned.month(),
        zoned.day(),
        zoned.hour(),
        zoned.minute(),
        zoned.second()
    );
    if offset == 0 {
        format!("{base}Z")
    } else {
        format!("{base}{}", format_offset_colon(offset))
    }
}

fn format_offset_colon(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.abs();
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let remaining = seconds % 60;
    if remaining == 0 {
        format!("{sign}{hours:02}:{minutes:02}")
    } else {
        format!("{sign}{hours:02}:{minutes:02}:{remaining:02}")
    }
}

fn format_offset_compact(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.abs();
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let remaining = seconds % 60;
    if remaining == 0 {
        format!("{sign}{hours:02}{minutes:02}")
    } else {
        format!("{sign}{hours:02}{minutes:02}{remaining:02}")
    }
}

const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const SHORT_WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const LONG_WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn weekday_index(zoned: &jiff::Zoned) -> usize {
    use jiff::civil::Weekday;
    match zoned.weekday() {
        Weekday::Monday => 0,
        Weekday::Tuesday => 1,
        Weekday::Wednesday => 2,
        Weekday::Thursday => 3,
        Weekday::Friday => 4,
        Weekday::Saturday => 5,
        Weekday::Sunday => 6,
    }
}

fn pad(value: i64, width: usize) -> String {
    format!("{value:0width$}", width = width)
}

/// Formats a zoned timestamp using a `java.time` pattern.
pub fn format_java_pattern(zoned: &jiff::Zoned, pattern: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut chars = pattern.chars().peekable();

    while let Some(character) = chars.next() {
        if character == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                output.push('\'');
                continue;
            }
            let mut literal = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '\'' {
                    closed = true;
                    break;
                }
                literal.push(next);
            }
            if !closed {
                return Err(format!("unterminated quote in date format '{pattern}'"));
            }
            output.push_str(&literal);
            continue;
        }

        if !character.is_ascii_alphabetic() {
            output.push(character);
            continue;
        }

        let mut width = 1usize;
        while chars.peek() == Some(&character) {
            chars.next();
            width += 1;
        }

        let offset = zoned.offset().seconds();
        match character {
            'y' | 'u' => {
                let year = i64::from(zoned.year());
                if width == 2 {
                    output.push_str(&pad(year.rem_euclid(100), 2));
                } else {
                    output.push_str(&pad(year, width));
                }
            }
            'M' | 'L' => match width {
                1 => output.push_str(&zoned.month().to_string()),
                2 => output.push_str(&pad(i64::from(zoned.month()), 2)),
                3 => output.push_str(SHORT_MONTHS[(zoned.month() - 1) as usize]),
                _ => output.push_str(LONG_MONTHS[(zoned.month() - 1) as usize]),
            },
            'd' => output.push_str(&pad(i64::from(zoned.day()), width)),
            'D' => output.push_str(&pad(i64::from(zoned.day_of_year()), width)),
            'E' => {
                let index = weekday_index(zoned);
                if width >= 4 {
                    output.push_str(LONG_WEEKDAYS[index]);
                } else {
                    output.push_str(SHORT_WEEKDAYS[index]);
                }
            }
            'e' => {
                let index = weekday_index(zoned);
                if width >= 4 {
                    output.push_str(LONG_WEEKDAYS[index]);
                } else {
                    output.push_str(SHORT_WEEKDAYS[index]);
                }
            }
            'a' => output.push_str(if zoned.hour() < 12 { "AM" } else { "PM" }),
            'H' => output.push_str(&pad(i64::from(zoned.hour()), width)),
            'k' => {
                let hour = if zoned.hour() == 0 { 24 } else { zoned.hour() };
                output.push_str(&pad(i64::from(hour), width));
            }
            'K' => output.push_str(&pad(i64::from(zoned.hour() % 12), width)),
            'h' => {
                let hour = zoned.hour() % 12;
                let hour = if hour == 0 { 12 } else { hour };
                output.push_str(&pad(i64::from(hour), width));
            }
            'm' => output.push_str(&pad(i64::from(zoned.minute()), width)),
            's' => output.push_str(&pad(i64::from(zoned.second()), width)),
            'S' => {
                let nanos = zoned.subsec_nanosecond().max(0) as u32;
                let digits = format!("{nanos:09}");
                let width = width.min(9);
                output.push_str(&digits[..width]);
            }
            'z' => {
                let info = zoned.time_zone().to_offset_info(zoned.timestamp());
                output.push_str(info.abbreviation());
            }
            'Z' => match width {
                4 => output.push_str(&format!("GMT{}", format_offset_colon(offset))),
                5 => output.push_str(&format_offset_colon(offset)),
                _ => output.push_str(&format_offset_compact(offset)),
            },
            'O' => match width {
                1 | 4 => output.push_str(&format!("GMT{}", format_offset_colon(offset))),
                _ => output.push_str(&format!("GMT{}", format_offset_compact(offset))),
            },
            'X' => match width {
                1 => {
                    if offset == 0 {
                        output.push('Z');
                    } else {
                        output.push_str(&format_offset_compact(offset));
                    }
                }
                2 => output.push_str(&format_offset_compact(offset)),
                3 => output.push_str(&format_offset_colon(offset)),
                _ => output.push_str(&format_offset_compact(offset)),
            },
            'x' => output.push_str(&format_offset_compact(offset)),
            'G' => output.push_str("AD"),
            'Q' | 'q' => output.push_str(&((zoned.month() - 1) / 3 + 1).to_string()),
            'w' => {
                let day = i64::from(zoned.day_of_year());
                output.push_str(&pad((day + 6) / 7, width));
            }
            other => output.push(other),
        }
    }

    Ok(output)
}

/// Applies a Rmock date offset such as `5 days`, `now +5 years`.
pub fn shift_date(
    date: RenderableDate,
    offset: &str,
    timezone_override: Option<&str>,
) -> Result<RenderableDate, String> {
    let timezone = match timezone_override {
        Some(value) => Some(parse_timezone(value)?),
        None => date.timezone.clone(),
    };
    let (amount, unit) = parse_offset_spec(offset)?;
    if amount == 0 {
        return Ok(RenderableDate { timezone, ..date });
    }
    let zoned = date
        .timestamp()
        .to_zoned(timezone.clone().unwrap_or(TimeZone::UTC));
    let span = match unit.as_str() {
        "SECONDS" => jiff::Span::new().seconds(amount),
        "MINUTES" => jiff::Span::new().minutes(amount),
        "HOURS" => jiff::Span::new().hours(amount),
        "DAYS" => jiff::Span::new().days(amount),
        "MONTHS" => jiff::Span::new().months(amount),
        "YEARS" => jiff::Span::new().years(amount),
        other => return Err(format!("unknown date/time unit '{other}'")),
    };
    let shifted = zoned
        .checked_add(span)
        .map_err(|error| format!("invalid date offset '{offset}': {error}"))?;
    Ok(RenderableDate {
        millis: shifted.timestamp().as_millisecond(),
        format: date.format,
        timezone,
    })
}

fn parse_offset_spec(offset: &str) -> Result<(i64, String), String> {
    let trimmed = offset.trim();
    if trimmed.eq_ignore_ascii_case("now") {
        return Ok((0, "SECONDS".to_owned()));
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let (amount, unit) = match parts.as_slice() {
        [amount, unit] => (*amount, *unit),
        [_now, amount, unit] => (*amount, *unit),
        _ => {
            return Err(format!(
                "offset '{offset}' must use the form '<amount> <unit>' or 'now <amount> <unit>'"
            ));
        }
    };
    let amount: i64 = amount
        .parse()
        .map_err(|_| format!("offset amount '{amount}' is not an integer"))?;
    let unit = unit.to_ascii_uppercase();
    if !matches!(
        unit.as_str(),
        "SECONDS" | "MINUTES" | "HOURS" | "DAYS" | "MONTHS" | "YEARS"
    ) {
        return Err(format!("unknown date/time unit '{unit}'"));
    }
    Ok((amount, unit))
}

/// Date truncation kinds supported by `truncateDate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTruncation {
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

impl DateTruncation {
    /// Parses a Rmock truncation name.
    pub fn parse(value: &str) -> Result<Self, String> {
        let normalized = value.trim().to_ascii_uppercase().replace(' ', "_");
        Ok(match normalized.as_str() {
            "FIRST_SECOND_OF_MINUTE" => Self::FirstSecondOfMinute,
            "FIRST_MINUTE_OF_HOUR" => Self::FirstMinuteOfHour,
            "FIRST_HOUR_OF_DAY" => Self::FirstHourOfDay,
            "FIRST_DAY_OF_MONTH" => Self::FirstDayOfMonth,
            "FIRST_DAY_OF_NEXT_MONTH" => Self::FirstDayOfNextMonth,
            "LAST_DAY_OF_MONTH" => Self::LastDayOfMonth,
            "FIRST_DAY_OF_YEAR" => Self::FirstDayOfYear,
            "FIRST_DAY_OF_NEXT_YEAR" => Self::FirstDayOfNextYear,
            "LAST_DAY_OF_YEAR" => Self::LastDayOfYear,
            _ => return Err(format!("unknown date truncation '{value}'")),
        })
    }
}

/// Truncates a date in its own timezone.
pub fn truncate_date(
    date: RenderableDate,
    truncation: DateTruncation,
) -> Result<RenderableDate, String> {
    let timezone = date.timezone.clone().unwrap_or(TimeZone::UTC);
    let zoned = date.timestamp().to_zoned(timezone.clone());
    let datetime = zoned.datetime();
    let date_part = datetime.date();
    let truncated = match truncation {
        DateTruncation::FirstSecondOfMinute => DateTime::from_parts(
            date_part,
            Time::new(datetime.hour(), datetime.minute(), 0, 0)
                .map_err(|error| error.to_string())?,
        ),
        DateTruncation::FirstMinuteOfHour => DateTime::from_parts(
            date_part,
            Time::new(datetime.hour(), 0, 0, 0).map_err(|error| error.to_string())?,
        ),
        DateTruncation::FirstHourOfDay => DateTime::from_parts(date_part, Time::MIN),
        DateTruncation::FirstDayOfMonth => {
            DateTime::from_parts(date_part.first_of_month(), Time::MIN)
        }
        DateTruncation::FirstDayOfNextMonth => DateTime::from_parts(
            date_part
                .last_of_month()
                .tomorrow()
                .map_err(|error| error.to_string())?,
            Time::MIN,
        ),
        DateTruncation::LastDayOfMonth => {
            DateTime::from_parts(date_part.last_of_month(), Time::MIN)
        }
        DateTruncation::FirstDayOfYear => {
            DateTime::from_parts(date_part.first_of_year(), Time::MIN)
        }
        DateTruncation::FirstDayOfNextYear => DateTime::from_parts(
            date_part
                .last_of_year()
                .tomorrow()
                .map_err(|error| error.to_string())?,
            Time::MIN,
        ),
        DateTruncation::LastDayOfYear => DateTime::from_parts(date_part.last_of_year(), Time::MIN),
    };
    let truncated = truncated
        .to_zoned(timezone.clone())
        .map_err(|error| format!("invalid truncated date: {error}"))?;
    Ok(RenderableDate {
        millis: truncated.timestamp().as_millisecond(),
        format: None,
        timezone: Some(timezone),
    })
}

/// A parsed date with an optional timezone hint from the source string.
#[derive(Clone, Debug)]
pub struct ParsedDate {
    /// Parsed timestamp.
    pub date: RenderableDate,
}

/// Parses a date using the Rmock default parser set.
pub fn parse_date_with_format(value: &str, format: Option<&str>) -> Result<ParsedDate, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("date string must not be empty".to_owned());
    }

    if let Some(format) = format {
        if format.eq_ignore_ascii_case("unix") {
            let seconds: i64 = value
                .parse()
                .map_err(|_| format!("'{value}' is not a valid Unix timestamp"))?;
            return Ok(ParsedDate {
                date: RenderableDate::from_millis(seconds.saturating_mul(1000), None, None),
            });
        }
        if format.eq_ignore_ascii_case("epoch") {
            let millis: i64 = value
                .parse()
                .map_err(|_| format!("'{value}' is not a valid epoch timestamp"))?;
            return Ok(ParsedDate {
                date: RenderableDate::from_millis(millis, None, None),
            });
        }
        return parse_with_java_pattern(value, format);
    }

    parse_default(value)
}

fn parse_default(value: &str) -> Result<ParsedDate, String> {
    if let Ok(timestamp) = value.parse::<Timestamp>() {
        return Ok(ParsedDate {
            date: RenderableDate::new(timestamp, None, timezone_hint(value)),
        });
    }
    let normalized = value.replace(' ', "+");
    if normalized != value
        && let Ok(timestamp) = normalized.parse::<Timestamp>()
    {
        return Ok(ParsedDate {
            date: RenderableDate::new(timestamp, None, timezone_hint(&normalized)),
        });
    }
    if let Ok(zoned) = rfc2822::parse(value) {
        return Ok(ParsedDate {
            date: RenderableDate::new(zoned.timestamp(), None, None),
        });
    }
    if let Ok(datetime) = value.parse::<DateTime>() {
        let zoned = datetime
            .to_zoned(TimeZone::UTC)
            .map_err(|error| format!("'{value}' is not a valid date: {error}"))?;
        return Ok(ParsedDate {
            date: RenderableDate::new(zoned.timestamp(), None, None),
        });
    }
    if let Ok(date) = value.parse::<Date>() {
        let zoned = date
            .to_datetime(Time::MIN)
            .to_zoned(TimeZone::UTC)
            .map_err(|error| format!("'{value}' is not a valid date: {error}"))?;
        return Ok(ParsedDate {
            date: RenderableDate::new(zoned.timestamp(), None, None),
        });
    }
    if let Some(timestamp) = parse_legacy_http_date(value) {
        return Ok(ParsedDate {
            date: RenderableDate::new(timestamp, None, None),
        });
    }
    Err(format!("'{value}' is not a valid date"))
}

fn timezone_hint(value: &str) -> Option<TimeZone> {
    let value = value.trim();
    let offset = if value.ends_with('Z') || value.ends_with('z') {
        Some(Offset::UTC)
    } else {
        let start = value
            .char_indices()
            .rev()
            .find(|(_, character)| *character == '+' || *character == '-')
            .map(|(index, _)| index)?;
        parse_offset(&value[start..])
    }?;
    Some(offset.to_time_zone())
}

fn parse_with_java_pattern(value: &str, pattern: &str) -> Result<ParsedDate, String> {
    let has_day = has_pattern_field(pattern, 'd') || has_pattern_field(pattern, 'D');
    let has_month = has_pattern_field(pattern, 'M') || has_pattern_field(pattern, 'L');
    let has_year = has_pattern_field(pattern, 'y') || has_pattern_field(pattern, 'u');
    let has_time = has_pattern_field(pattern, 'H')
        || has_pattern_field(pattern, 'h')
        || has_pattern_field(pattern, 'k')
        || has_pattern_field(pattern, 'K')
        || has_pattern_field(pattern, 'm')
        || has_pattern_field(pattern, 's');
    let has_zone = has_pattern_field(pattern, 'z')
        || has_pattern_field(pattern, 'Z')
        || has_pattern_field(pattern, 'X')
        || has_pattern_field(pattern, 'O');

    if has_year && !has_month && !has_day && !has_time {
        let year = extract_leading_year(value, pattern)?;
        let date = Date::new(year, 1, 1).map_err(|error| error.to_string())?;
        return date_to_parsed(date);
    }

    if has_year && has_month && !has_day && !has_time {
        let (year, month) = extract_year_month(value, pattern)?;
        let date = Date::new(year, month, 1).map_err(|error| error.to_string())?;
        return date_to_parsed(date);
    }

    let strftime = java_pattern_to_strftime(pattern)?;
    if has_zone && let Ok(timestamp) = Timestamp::strptime(&strftime, value) {
        return Ok(ParsedDate {
            date: RenderableDate::new(timestamp, None, None),
        });
    }
    if has_time && let Ok(datetime) = DateTime::strptime(&strftime, value) {
        let zoned = datetime
            .to_zoned(TimeZone::UTC)
            .map_err(|error| format!("'{value}' is not a valid date: {error}"))?;
        return Ok(ParsedDate {
            date: RenderableDate::new(zoned.timestamp(), None, None),
        });
    }
    if let Ok(date) = Date::strptime(&strftime, value) {
        return date_to_parsed(date);
    }
    if let Ok(datetime) = DateTime::strptime(&strftime, value) {
        let zoned = datetime
            .to_zoned(TimeZone::UTC)
            .map_err(|error| format!("'{value}' is not a valid date: {error}"))?;
        return Ok(ParsedDate {
            date: RenderableDate::new(zoned.timestamp(), None, None),
        });
    }
    Err(format!("'{value}' does not match date format '{pattern}'"))
}

fn date_to_parsed(date: Date) -> Result<ParsedDate, String> {
    let zoned = date
        .to_datetime(Time::MIN)
        .to_zoned(TimeZone::UTC)
        .map_err(|error| error.to_string())?;
    Ok(ParsedDate {
        date: RenderableDate::new(zoned.timestamp(), None, None),
    })
}

fn extract_leading_year(value: &str, pattern: &str) -> Result<i16, String> {
    let width = pattern
        .chars()
        .take_while(|character| *character == 'y' || *character == 'u')
        .count()
        .max(1);
    let digits: String = value
        .chars()
        .take_while(char::is_ascii_digit)
        .take(width)
        .collect();
    digits
        .parse()
        .map_err(|_| format!("'{value}' does not match date format '{pattern}'"))
}

fn extract_year_month(value: &str, pattern: &str) -> Result<(i16, i8), String> {
    let year_width = pattern
        .chars()
        .take_while(|character| *character == 'y' || *character == 'u')
        .count()
        .max(1);
    let mut chars = value.chars().peekable();
    let mut year_digits = String::new();
    while year_digits.len() < year_width {
        match chars.next() {
            Some(character) if character.is_ascii_digit() => year_digits.push(character),
            _ => break,
        }
    }
    while matches!(chars.peek(), Some('-' | '/' | '.')) {
        chars.next();
    }
    let mut month_digits = String::new();
    while month_digits.len() < 2 {
        match chars.next() {
            Some(character) if character.is_ascii_digit() => month_digits.push(character),
            _ => break,
        }
    }
    let year: i16 = year_digits
        .parse()
        .map_err(|_| format!("'{value}' does not match date format '{pattern}'"))?;
    let month: i8 = month_digits
        .parse()
        .map_err(|_| format!("'{value}' does not match date format '{pattern}'"))?;
    Ok((year, month))
}

fn has_pattern_field(pattern: &str, field: char) -> bool {
    let mut chars = pattern.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                continue;
            }
            for next in chars.by_ref() {
                if next == '\'' {
                    break;
                }
            }
            continue;
        }
        if character == field {
            return true;
        }
    }
    false
}

fn parse_legacy_http_date(value: &str) -> Option<Timestamp> {
    // RFC 1036: Sunday, 06-Nov-94 08:49:37 GMT
    if value.contains(',') && value.contains('-') {
        let (_, rest) = value.split_once(',')?;
        let mut parts = rest.split_whitespace();
        let date = parts.next()?;
        let time = parts.next()?;
        let zone = parts.next()?;
        if !zone.eq_ignore_ascii_case("GMT") && !zone.eq_ignore_ascii_case("UTC") {
            return None;
        }
        let mut date_parts = date.split('-');
        let day: i8 = date_parts.next()?.parse().ok()?;
        let month = month_number(date_parts.next()?)?;
        let year: i16 = date_parts.next()?.parse().ok()?;
        let year = if year < 100 {
            if year < 80 { 2000 + year } else { 1900 + year }
        } else {
            year
        };
        let (hour, minute, second) = parse_time_of_day(time)?;
        let date = Date::new(year, month, day).ok()?;
        let time = Time::new(hour, minute, second, 0).ok()?;
        return date
            .to_datetime(time)
            .to_zoned(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }

    // asctime: Sun Nov  6 08:49:37 1994
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() == 5 {
        let month = month_number(parts[1])?;
        let day: i8 = parts[2].parse().ok()?;
        let (hour, minute, second) = parse_time_of_day(parts[3])?;
        let year: i16 = parts[4].parse().ok()?;
        let date = Date::new(year, month, day).ok()?;
        let time = Time::new(hour, minute, second, 0).ok()?;
        return date
            .to_datetime(time)
            .to_zoned(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }

    None
}

fn parse_time_of_day(value: &str) -> Option<(i8, i8, i8)> {
    let mut parts = value.split(':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    let second = parts.next()?.parse().ok()?;
    Some((hour, minute, second))
}

fn month_number(value: &str) -> Option<i8> {
    SHORT_MONTHS
        .iter()
        .position(|month| month.eq_ignore_ascii_case(value))
        .map(|index| index as i8 + 1)
}

/// Converts a `java.time` pattern into a jiff/strftime pattern for parsing.
pub fn java_pattern_to_strftime(pattern: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                output.push('\'');
                continue;
            }
            let mut literal = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '\'' {
                    closed = true;
                    break;
                }
                literal.push(next);
            }
            if !closed {
                return Err(format!("unterminated quote in date format '{pattern}'"));
            }
            for character in literal.chars() {
                if character == '%' {
                    output.push_str("%%");
                } else {
                    output.push(character);
                }
            }
            continue;
        }
        if !character.is_ascii_alphabetic() {
            output.push(character);
            continue;
        }
        let mut width = 1usize;
        while chars.peek() == Some(&character) {
            chars.next();
            width += 1;
        }
        let replacement = match character {
            'y' | 'u' => "%Y".to_owned(),
            'M' | 'L' => match width {
                1 | 2 => "%m".to_owned(),
                3 => "%b".to_owned(),
                _ => "%B".to_owned(),
            },
            'd' => "%d".to_owned(),
            'D' => "%j".to_owned(),
            'E' | 'e' => "%a".to_owned(),
            'a' => "%p".to_owned(),
            'H' | 'k' => "%H".to_owned(),
            'h' | 'K' => "%I".to_owned(),
            'm' => "%M".to_owned(),
            's' => "%S".to_owned(),
            'S' => format!("%{width}f"),
            'z' | 'Z' | 'O' | 'X' | 'x' => "%z".to_owned(),
            other => other.to_string(),
        };
        output.push_str(&replacement);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, tz::TimeZone};

    use super::{
        DateTruncation, RenderableDate, format_java_pattern, parse_date_with_format,
        parse_timezone, shift_date, truncate_date,
    };

    fn date(millis: i64) -> RenderableDate {
        RenderableDate::from_millis(millis, None, None)
    }

    #[test]
    fn default_format_matches_iso8601_without_millis() {
        let value = date(1_729_266_504_010);
        assert_eq!(value.to_string(), "2024-10-18T15:48:24Z");
    }

    #[test]
    fn custom_format_handles_excessive_precision() {
        let value = RenderableDate::from_millis(
            1_729_266_504_010,
            Some("yyyy-MM-dd'T'HH:mm:ss.SSSSSS'Z'".to_owned()),
            Some(TimeZone::UTC),
        );
        assert_eq!(value.to_string(), "2024-10-18T15:48:24.010000Z");
    }

    #[test]
    fn formats_in_iana_timezone() {
        let timestamp = Timestamp::from_millisecond(1_696_856_400_000).expect("timestamp");
        let value = RenderableDate::new(
            timestamp,
            None,
            Some(parse_timezone("Australia/Sydney").expect("timezone")),
        );
        assert_eq!(value.to_string(), "2023-10-10T00:00:00+11:00");
    }

    #[test]
    fn formats_compact_offset() {
        let zoned = Timestamp::from_millisecond(1_696_856_400_000)
            .expect("timestamp")
            .to_zoned(parse_timezone("Australia/Sydney").expect("timezone"));
        assert_eq!(
            format_java_pattern(&zoned, "yyyy-MM-dd HH:mm:ssZ").expect("format"),
            "2023-10-10 00:00:00+1100"
        );
    }

    #[test]
    fn parses_iso_and_custom_formats() {
        assert!(parse_date_with_format("2018-05-01T01:02:03Z", None).is_ok());
        assert!(parse_date_with_format("Tue, 01 Jun 2021 15:16:17 GMT", None).is_ok());
        assert!(parse_date_with_format("01/02/2003", Some("dd/MM/yyyy")).is_ok());
        assert!(parse_date_with_format("01/02/2003 05:06:07", Some("dd/MM/yyyy HH:mm:ss")).is_ok());
        assert!(parse_date_with_format("1577964091000", Some("epoch")).is_ok());
        assert!(parse_date_with_format("2021-10", Some("yyyy-MM")).is_ok());
        assert!(parse_date_with_format("2021", Some("yyyy")).is_ok());
    }

    #[test]
    fn shifts_and_truncates() {
        let parsed = parse_date_with_format("2018-05-05T10:11:12Z", None)
            .expect("date")
            .date;
        let shifted = shift_date(parsed, "-1 days", None).expect("shift");
        assert_eq!(shifted.to_string(), "2018-05-04T10:11:12Z");
    }

    #[test]
    fn truncates_in_timezone() {
        let parsed = parse_date_with_format("2020-03-27T11:22:33Z", None)
            .expect("date")
            .date;
        let truncated = truncate_date(parsed, DateTruncation::LastDayOfMonth).expect("truncate");
        assert_eq!(truncated.to_string(), "2020-03-31T00:00:00Z");
    }
}
