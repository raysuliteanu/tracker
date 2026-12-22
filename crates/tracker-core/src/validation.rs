//! Field limits (PRD §6.1): titles, notes, labels, project and display names, and
//! parsing priorities and statuses from text.

use std::str::FromStr;

use crate::{Error, Priority, TaskStatus};

pub fn validate_title(title: &str) -> Result<(), Error> {
    let length = title.chars().count();
    if length == 0 {
        return Err(invalid("title", "must contain at least one character"));
    }
    if length > TITLE_MAX_CHARS {
        return Err(invalid(
            "title",
            format!("must contain at most {TITLE_MAX_CHARS} characters"),
        ));
    }
    if is_multiline(title) {
        return Err(invalid("title", "must be on one line"));
    }
    Ok(())
}

// Limits on what commands accept (TRK-123). Ops from storage or other devices
// are applied whatever they hold. With these maxima, a task with every field
// full still fits in the relay's default 64 KiB per op once sealed, which a
// property test in tracker-sync checks.
const TITLE_MAX_CHARS: usize = 200;
const NOTES_MAX_BYTES: usize = 32 * 1024;
const LABEL_MAX_CHARS: usize = 50;
pub const LABELS_MAX_PER_TASK: usize = 20;
const PROJECT_NAME_MAX_CHARS: usize = 100;
const DISPLAY_NAME_MAX_CHARS: usize = 50;

fn is_multiline(text: &str) -> bool {
    text.chars()
        .any(|character| matches!(character, '\n' | '\r'))
}

pub fn validate_notes(notes: &str) -> Result<(), Error> {
    if notes.len() > NOTES_MAX_BYTES {
        return Err(invalid(
            "notes",
            format!("must be at most 32 KiB, but are {} bytes", notes.len()),
        ));
    }
    Ok(())
}

pub fn validate_label(label: &str) -> Result<(), Error> {
    let length = label.chars().count();
    if length == 0 || length > LABEL_MAX_CHARS {
        return Err(invalid(
            "label",
            format!("must contain 1 to {LABEL_MAX_CHARS} characters"),
        ));
    }
    if is_multiline(label) {
        return Err(invalid("label", "must be on one line"));
    }
    if label.contains(',') {
        return Err(invalid("label", "must not contain a comma"));
    }
    if label.trim() != label {
        return Err(invalid("label", "must not start or end with whitespace"));
    }
    Ok(())
}

/// A person's display name in a project (sharing design §6.7). Commands match
/// people by name, so it is trimmed text on one line with no control
/// characters (Unicode category Cc).
pub fn validate_display_name(name: &str) -> Result<(), Error> {
    let length = name.chars().count();
    if length == 0 || length > DISPLAY_NAME_MAX_CHARS {
        return Err(invalid(
            "display name",
            format!("must contain 1 to {DISPLAY_NAME_MAX_CHARS} characters"),
        ));
    }
    if is_multiline(name) {
        return Err(invalid("display name", "must be on one line"));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid(
            "display name",
            "must not contain control characters",
        ));
    }
    if name.trim() != name {
        return Err(invalid(
            "display name",
            "must not start or end with whitespace",
        ));
    }
    Ok(())
}

pub fn validate_label_count(count: usize) -> Result<(), Error> {
    if count > LABELS_MAX_PER_TASK {
        return Err(invalid(
            "labels",
            format!("a task can have at most {LABELS_MAX_PER_TASK} labels"),
        ));
    }
    Ok(())
}

pub fn validate_project_name(name: &str) -> Result<(), Error> {
    let length = name.chars().count();
    if length == 0 || length > PROJECT_NAME_MAX_CHARS {
        return Err(invalid(
            "project name",
            format!("must contain 1 to {PROJECT_NAME_MAX_CHARS} characters"),
        ));
    }
    if is_multiline(name) {
        return Err(invalid("project name", "must be on one line"));
    }
    Ok(())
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

    use super::{validate_display_name, validate_label, validate_title};
    use crate::parse_due_date;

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
    fn labels_are_short_free_text_on_one_line() {
        for label in ["work", "two words", "☃", "a"] {
            assert!(
                validate_label(label).is_ok(),
                "label {label:?} should be valid"
            );
        }
        for label in ["", "multi\nline", " a ", "a,b"] {
            assert!(
                validate_label(label).is_err(),
                "label {label:?} should be invalid"
            );
        }
    }

    #[test]
    fn display_names_are_short_and_on_one_line() {
        for name in ["Dana", "Dana Q. Public", "☃", &"é".repeat(50)] {
            assert!(
                validate_display_name(name).is_ok(),
                "name {name:?} should be valid"
            );
        }
        for name in ["", " Dana", "Dana ", "Da\nna", "Da\rna", &"é".repeat(51)] {
            assert!(
                validate_display_name(name).is_err(),
                "name {name:?} should be invalid"
            );
        }
    }

    #[test]
    fn display_names_hold_no_control_characters() {
        for name in [
            "Da\tna",
            "Da\u{0}na",
            "Da\u{7f}na",
            "Da\u{85}na",
            "Da\u{9b}na",
        ] {
            assert!(
                validate_display_name(name).is_err(),
                "name {name:?} should be invalid"
            );
        }
    }
}
