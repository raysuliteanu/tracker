//! Dates as people type and read them (TRK-131, TRK-132). Storage and JSON
//! always use ISO `YYYY-MM-DD`; this module turns other forms into a date
//! once, when a command runs.

use std::str::FromStr;

use jiff::{
    Span,
    civil::{Date, Weekday},
};

use crate::Error;

/// How dates are shown, and how numeric dates are read: the `date_format`
/// setting. ISO `YYYY-MM-DD` is always accepted on input as well.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DateFormat {
    #[default]
    YearMonthDay,
    DayMonthYear,
    MonthDayYear,
}

impl DateFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::YearMonthDay => "YYYY-MM-DD",
            Self::DayMonthYear => "DD-MM-YYYY",
            Self::MonthDayYear => "MM-DD-YYYY",
        }
    }

    pub fn format(self, date: Date) -> String {
        let (year, month, day) = (date.year(), date.month(), date.day());
        match self {
            Self::YearMonthDay => format!("{year:04}-{month:02}-{day:02}"),
            Self::DayMonthYear => format!("{day:02}-{month:02}-{year:04}"),
            Self::MonthDayYear => format!("{month:02}-{day:02}-{year:04}"),
        }
    }

    /// Reads a numeric date in this format, or `None`.
    fn parse_numeric(self, value: &str) -> Option<Date> {
        let parts: Vec<&str> = value.split('-').collect();
        let [first, second, third] = parts.as_slice() else {
            return None;
        };
        let (year, month, day) = match self {
            Self::YearMonthDay => (first, second, third),
            Self::DayMonthYear => (third, second, first),
            Self::MonthDayYear => (third, first, second),
        };
        let year = number(year, 4..=4)?;
        let month = number(month, 1..=2)?;
        let day = number(day, 1..=2)?;
        Date::new(year, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()
    }
}

impl FromStr for DateFormat {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Error> {
        [Self::YearMonthDay, Self::DayMonthYear, Self::MonthDayYear]
            .into_iter()
            .find(|format| format.name().eq_ignore_ascii_case(value))
            .ok_or_else(|| Error::InvalidField {
                field: "date format",
                reason: "expected YYYY-MM-DD, DD-MM-YYYY or MM-DD-YYYY".to_owned(),
            })
    }
}

/// Parses digits only, of a length in `digits`.
fn number(text: &str, digits: std::ops::RangeInclusive<usize>) -> Option<i16> {
    (digits.contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Parses a date in strict ISO `YYYY-MM-DD`, as stored. A time is refused.
pub fn parse_due_date(value: &str) -> Result<Date, Error> {
    DateFormat::YearMonthDay
        .parse_numeric(value)
        .ok_or_else(|| Error::InvalidField {
            field: "due date",
            reason: format!("\"{value}\" is not a valid YYYY-MM-DD date"),
        })
}

/// Parses a date a person typed, relative to `today`: `today`, `tomorrow`, a
/// count of days, weeks or months such as `3d`, `2w` or `1m`, a weekday such
/// as `fri` (the next one after today), a numeric date in `format`, or ISO.
/// A month that is too short ends on its last day.
pub fn parse_date_input(value: &str, today: Date, format: DateFormat) -> Result<Date, Error> {
    let lower = value.trim().to_ascii_lowercase();
    let date = match lower.as_str() {
        "today" => Some(today),
        "tomorrow" => today.checked_add(Span::new().days(1)).ok(),
        text => relative(text, today)
            .or_else(|| next_weekday(text, today))
            .or_else(|| format.parse_numeric(text))
            .or_else(|| DateFormat::YearMonthDay.parse_numeric(text)),
    };
    date.ok_or_else(|| Error::InvalidField {
        field: "due date",
        reason: format!(
            "\"{value}\" is not a date; use {}, today, tomorrow, a count such as 3d, 2w or 1m, or a weekday such as fri",
            format.name()
        ),
    })
}

fn relative(text: &str, today: Date) -> Option<Date> {
    let unit = text.chars().last()?;
    let count: i64 = text
        .strip_suffix(unit)?
        .parse()
        .ok()
        .filter(|count| *count >= 0)?;
    if !text[..text.len() - 1]
        .bytes()
        .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let span = match unit {
        'd' => Span::new().try_days(count).ok()?,
        'w' => Span::new().try_weeks(count).ok()?,
        'm' => Span::new().try_months(count).ok()?,
        _ => return None,
    };
    today.checked_add(span).ok()
}

fn next_weekday(text: &str, today: Date) -> Option<Date> {
    let weekday = [
        ("mon", Weekday::Monday),
        ("tue", Weekday::Tuesday),
        ("wed", Weekday::Wednesday),
        ("thu", Weekday::Thursday),
        ("fri", Weekday::Friday),
        ("sat", Weekday::Saturday),
        ("sun", Weekday::Sunday),
    ]
    .into_iter()
    .find(|(short, weekday)| text == *short || text == format!("{weekday:?}").to_ascii_lowercase())?
    .1;
    let ahead =
        (weekday.to_monday_zero_offset() - today.weekday().to_monday_zero_offset()).rem_euclid(7);
    let days = if ahead == 0 { 7 } else { ahead };
    today.checked_add(Span::new().days(days)).ok()
}
