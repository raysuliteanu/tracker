//! Dates typed by people (TRK-131, TRK-132): relative forms, a configured
//! format, and strict parsing.

#![allow(clippy::expect_used)]

use jiff::civil::{Date, date};
use tracker_core::{DateFormat, Error, parse_date_input, parse_due_date};

// A Saturday.
const TODAY: Date = date(2026, 12, 19);

fn parse(value: &str, format: DateFormat) -> Result<Date, Error> {
    parse_date_input(value, TODAY, format)
}

fn iso(value: &str) -> Date {
    parse(value, DateFormat::YearMonthDay).unwrap_or_else(|error| panic!("{value}: {error}"))
}

#[test]
fn relative_dates_count_from_today() {
    assert_eq!(iso("today"), TODAY);
    assert_eq!(iso("tomorrow"), date(2026, 12, 20));
    assert_eq!(iso("0d"), TODAY);
    assert_eq!(iso("3d"), date(2026, 12, 22));
    assert_eq!(iso("2w"), date(2027, 1, 2));
    assert_eq!(iso("1m"), date(2027, 1, 19));
    assert_eq!(iso("TOMORROW"), date(2026, 12, 20), "case is ignored");
}

#[test]
fn months_that_are_too_short_end_on_their_last_day() {
    let january_31 = date(2027, 1, 31);
    assert_eq!(
        parse_date_input("1m", january_31, DateFormat::YearMonthDay).expect("1m"),
        date(2027, 2, 28)
    );
}

#[test]
fn a_weekday_is_the_next_one_after_today() {
    assert_eq!(iso("mon"), date(2026, 12, 21));
    assert_eq!(iso("friday"), date(2026, 12, 25));
    assert_eq!(
        iso("sat"),
        date(2026, 12, 26),
        "today's weekday is a week away"
    );
    assert_eq!(iso("Sun"), date(2026, 12, 20));
}

#[test]
fn numeric_dates_follow_the_configured_format_and_iso_always_works() {
    for format in [
        DateFormat::YearMonthDay,
        DateFormat::DayMonthYear,
        DateFormat::MonthDayYear,
    ] {
        assert_eq!(
            parse("2026-03-04", format).expect("ISO"),
            date(2026, 3, 4),
            "{format:?}"
        );
    }
    assert_eq!(
        parse("04-03-2026", DateFormat::DayMonthYear).expect("day first"),
        date(2026, 3, 4)
    );
    assert_eq!(
        parse("03-04-2026", DateFormat::MonthDayYear).expect("month first"),
        date(2026, 3, 4)
    );
    assert_eq!(
        parse("4-3-2026", DateFormat::DayMonthYear).expect("single digits"),
        date(2026, 3, 4)
    );
    assert!(parse("04-03-2026", DateFormat::YearMonthDay).is_err());
    assert!(
        parse("31-12-2026", DateFormat::MonthDayYear).is_err(),
        "no month 31"
    );
}

#[test]
fn anything_else_is_refused_with_the_accepted_forms() {
    for value in [
        "2026-12-31T10:00",
        "2026-12-31 10:00",
        "2026-02-30",
        "12/31",
        "3",
        "-3d",
        "3x",
        // A count with a unit of several bytes, which once panicked.
        "2ò",
        "someday",
        "",
    ] {
        let error = parse(value, DateFormat::DayMonthYear).expect_err(value);
        let Error::InvalidField { field, reason } = &error else {
            panic!("{value}: {error:?}");
        };
        assert_eq!(*field, "due date");
        assert!(
            reason.contains("DD-MM-YYYY") && reason.contains("3d"),
            "{reason}"
        );
    }
}

#[test]
fn stored_dates_are_strict_iso() {
    assert_eq!(
        parse_due_date("2026-12-31").expect("ISO"),
        date(2026, 12, 31)
    );
    assert!(
        parse_due_date("2026-12-31T10:00").is_err(),
        "a time is not a date"
    );
}

#[test]
fn formats_display_and_parse_by_name() {
    let day = date(2026, 3, 4);
    for (name, shown) in [
        ("YYYY-MM-DD", "2026-03-04"),
        ("DD-MM-YYYY", "04-03-2026"),
        ("MM-DD-YYYY", "03-04-2026"),
    ] {
        let format: DateFormat = name.parse().expect("format name");
        assert_eq!(format.name(), name);
        assert_eq!(format.format(day), shown);
    }
    assert_eq!(DateFormat::default(), DateFormat::YearMonthDay);
    assert!("DD/MM/YYYY".parse::<DateFormat>().is_err());
}
