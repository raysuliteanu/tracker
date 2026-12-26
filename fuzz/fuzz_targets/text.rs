//! Hand-written text parsing: dates a person types, the normalizing of names,
//! titles and labels that ops and export files carry, project keys and task
//! names, and the canonical sequences and origins of the protocol.

#![no_main]

use std::collections::BTreeMap;

use jiff::civil::date;
use libfuzzer_sys::fuzz_target;
use tracker_core::{
    DateFormat, TaskNames, View, name_gives_key, normalize_display_name, normalize_key,
    normalize_label, normalize_project_name, normalize_text, normalize_title, parse_date_input,
    parse_due_date,
};
use tracker_proto::{Origin, Sequence};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    let today = date(2026, 12, 26);
    for format in [
        DateFormat::YearMonthDay,
        DateFormat::DayMonthYear,
        DateFormat::MonthDayYear,
    ] {
        if let Ok(day) = parse_date_input(text, today, format) {
            // A date that was typed is stored as ISO, which reads back.
            let stored = DateFormat::YearMonthDay.format(day);
            assert_eq!(parse_due_date(&stored).ok(), Some(day), "{stored}");
            assert_eq!(
                parse_date_input(&format.format(day), today, format).ok(),
                Some(day)
            );
        }
    }
    if let Ok(day) = parse_due_date(text) {
        assert_eq!(
            parse_due_date(&DateFormat::YearMonthDay.format(day)).ok(),
            Some(day)
        );
    }
    let _ = text.parse::<DateFormat>();

    // A stored value is normalized again on import, which must keep it.
    let normalized = normalize_text(text);
    assert_eq!(normalize_text(&normalized), normalized);
    for normalize in [
        normalize_title,
        normalize_label,
        normalize_project_name,
        normalize_display_name,
        normalize_key,
    ] {
        if let Ok(value) = normalize(text) {
            assert_eq!(normalize(&value).ok(), Some(value));
        }
    }
    let _ = name_gives_key(text);
    let _ = TaskNames::new(&View::default(), &BTreeMap::new()).resolve(text);

    if let Ok(sequence) = text.parse::<Sequence>() {
        assert_eq!(sequence.to_string(), text);
    }
    if let Ok(origin) = text.parse::<Origin>() {
        assert_eq!(origin.as_str(), text);
    }
});
