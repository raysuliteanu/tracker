use std::str::FromStr;

use jiff::civil::Date;

use crate::{Error, Priority, TaskStatus};

pub fn validate_title(title: &str) -> Result<(), Error> {
    let length = title.chars().count();
    if length == 0 {
        return Err(invalid("title", "must contain at least one character"));
    }
    if length > 200 {
        return Err(invalid("title", "must contain at most 200 characters"));
    }
    if title
        .chars()
        .any(|character| matches!(character, '\n' | '\r'))
    {
        return Err(invalid("title", "must be on one line"));
    }
    Ok(())
}

pub fn validate_label(_label: &str) -> Result<(), Error> {
    Ok(())
}

pub fn parse_due_date(value: &str) -> Result<Date, Error> {
    value.parse().map_err(|error| {
        invalid(
            "due date",
            format!("expected a valid YYYY-MM-DD date: {error}"),
        )
    })
}

fn invalid(field: &'static str, reason: impl Into<String>) -> Error {
    Error::InvalidField {
        field,
        reason: reason.into(),
    }
}

impl FromStr for Priority {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            _ => Err(invalid("priority", "expected low, medium, or high")),
        }
    }
}

impl FromStr for TaskStatus {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pending" => Ok(Self::Pending),
            "active" => Ok(Self::Active),
            "waiting" => Ok(Self::Waiting),
            "done" => Ok(Self::Done),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(invalid(
                "status",
                "expected pending, active, waiting, done, or cancelled",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::{parse_due_date, validate_label, validate_title};

    #[test]
    fn title_boundaries_count_characters_not_bytes() {
        assert!(validate_title("a").is_ok());
        assert!(validate_title(&"é".repeat(200)).is_ok());
        assert!(validate_title("").is_err());
        assert!(validate_title(&"é".repeat(201)).is_err());
    }

    #[test]
    fn titles_must_be_on_one_line() {
        assert!(validate_title("first\nsecond").is_err());
        assert!(validate_title("first\rsecond").is_err());
        assert!(validate_title("first\r\nsecond").is_err());
    }

    #[test]
    fn priority_has_a_fixed_scale() {
        assert_eq!(
            "low".parse::<crate::Priority>().expect("low priority"),
            crate::Priority::Low
        );
        assert_eq!(
            "medium"
                .parse::<crate::Priority>()
                .expect("medium priority"),
            crate::Priority::Medium
        );
        assert_eq!(
            "high".parse::<crate::Priority>().expect("high priority"),
            crate::Priority::High
        );
        assert!("urgent".parse::<crate::Priority>().is_err());
        assert!("HIGH".parse::<crate::Priority>().is_err());
    }

    #[test]
    fn due_dates_are_valid_civil_dates() {
        assert_eq!(
            parse_due_date("2028-02-29").expect("leap day"),
            date(2028, 2, 29)
        );
        assert!(parse_due_date("2026-02-29").is_err());
        assert!(parse_due_date("2026-13-01").is_err());
        assert!(parse_due_date("next Tuesday").is_err());
    }

    #[test]
    fn labels_are_free_form_strings() {
        for label in ["", "work", "two words", "multi\nline", "☃", " a "] {
            assert!(
                validate_label(label).is_ok(),
                "label {label:?} should be valid"
            );
        }
    }
}
