// SPDX-License-Identifier: Apache-2.0

//! Date/time helpers.

use std::sync::Arc;

use handlebars::{Helper, HelperDef, RenderError, RenderErrorReason, ScopedJson};
use rm_core::ports::Clock;
use serde_json::Value;

use super::util::{arg, arg_string, error_message, hash_string};
use crate::dates::{
    DateTruncation, RenderableDate, parse_date_with_format, parse_timezone, shift_date,
    truncate_date,
};

fn date_from_argument(h: &Helper<'_>) -> Result<RenderableDate, String> {
    let Some(value) = arg(h, 0) else {
        return Err("A date object must be passed to the date helper".to_owned());
    };
    match value {
        Value::String(text) => Ok(parse_date_with_format(text, None)?.date),

        _ => Err("A date object must be passed to the date helper".to_owned()),
    }
}

fn apply_timezone(date: RenderableDate, timezone: Option<&str>) -> Result<RenderableDate, String> {
    match timezone {
        Some(timezone) => {
            let parsed = parse_timezone(timezone)?;
            Ok(RenderableDate::from_millis(
                date.millis(),
                date.format().map(ToOwned::to_owned),
                Some(parsed),
            ))
        }
        None => Ok(date),
    }
}

pub struct NowHelper {
    /// Clock used to determine the current time.
    pub clock: Arc<dyn Clock>,
}

impl HelperDef for NowHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let timezone = hash_string(h, "timezone");
        let timezone = match timezone.as_deref() {
            Some(value) => match parse_timezone(value) {
                Ok(value) => Some(value),
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            },
            None => None,
        };
        let format = hash_string(h, "format");
        let mut date = RenderableDate::new(self.clock.now(), format, timezone);
        if let Some(offset) = hash_string(h, "offset") {
            date = match shift_date(date, &offset, None) {
                Ok(date) => date,
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            };
        }
        match date.to_formatted_string() {
            Ok(value) => Ok(ScopedJson::Derived(Value::String(value))),
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct DateHelper {
    /// Clock used when the context is not a date.
    pub clock: Arc<dyn Clock>,
}

impl HelperDef for DateHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let mut date = if arg(h, 0).is_some() {
            match date_from_argument(h) {
                Ok(date) => date,
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            }
        } else {
            RenderableDate::new(self.clock.now(), None, None)
        };
        let timezone = hash_string(h, "timezone");
        if timezone.is_some() {
            date = match apply_timezone(date, timezone.as_deref()) {
                Ok(date) => date,
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            };
        }
        if let Some(offset) = hash_string(h, "offset") {
            date = match shift_date(date, &offset, None) {
                Ok(date) => date,
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            };
        }
        let format = hash_string(h, "format");
        let date = RenderableDate::from_millis(date.millis(), format, date.timezone().cloned());
        match date.to_formatted_string() {
            Ok(value) => Ok(ScopedJson::Derived(Value::String(value))),
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct ParseDateHelper;

impl HelperDef for ParseDateHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(input) = arg_string(h, 0) else {
            return Err(
                RenderErrorReason::Other("parseDate requires a date string".to_owned()).into(),
            );
        };
        let format = hash_string(h, "format");
        match parse_date_with_format(&input, format.as_deref()) {
            Ok(parsed) => match parsed.date.to_formatted_string() {
                Ok(value) => Ok(ScopedJson::Derived(Value::String(value))),
                Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
            },
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct TruncateDateHelper;

impl HelperDef for TruncateDateHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(truncation) = arg_string(h, 1) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Truncation type must be specified as the first parameter to truncateDate",
            ))));
        };
        let truncation = match DateTruncation::parse(&truncation) {
            Ok(truncation) => truncation,
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        let date = match date_from_argument(h) {
            Ok(date) => date,
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        match truncate_date(date, truncation) {
            Ok(date) => match date.to_formatted_string() {
                Ok(value) => Ok(ScopedJson::Derived(Value::String(value))),
                Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
            },
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct DateFormatHelper;

impl HelperDef for DateFormatHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let mut date = match date_from_argument(h) {
            Ok(date) => date,
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        let format = hash_string(h, "format").or_else(|| arg_string(h, 1));
        if let Some(timezone) = hash_string(h, "timezone") {
            date = match apply_timezone(date, Some(&timezone)) {
                Ok(date) => date,
                Err(message) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(message))));
                }
            };
        }
        let date = RenderableDate::from_millis(date.millis(), format, date.timezone().cloned());
        match date.to_formatted_string() {
            Ok(value) => Ok(ScopedJson::Derived(Value::String(value))),
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}
