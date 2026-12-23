//! Field limits (PRD §6.1, ADR 0018): titles, notes, labels, project and
//! display names, and parsing priorities and statuses from text.
//!
//! Commands take one-line fields through the `normalize_*` functions, which
//! return the value to store: Unicode NFC, without whitespace at the ends,
//! checked. There is no way to check such a value without normalizing it.

use std::str::FromStr;

use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

use crate::{Error, Priority, TaskStatus};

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

/// A value as commands compare it: NFC, without whitespace at either end.
/// Use it for values given to find something, such as a label to filter by.
pub fn normalize_text(text: &str) -> String {
    let normalized: String = text.nfc().collect();
    match normalized.trim() {
        trimmed if trimmed.len() == normalized.len() => normalized,
        trimmed => trimmed.to_owned(),
    }
}

/// A name as compared for sameness: normalized and lower-cased. Two project
/// names are the same when their folds are equal.
pub fn fold_name(name: &str) -> String {
    normalize_text(name).to_lowercase().nfc().collect()
}

pub fn normalize_title(title: &str) -> Result<String, Error> {
    let title = normalize_text(title);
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
    check_one_line("title", &title)?;
    Ok(title)
}

pub fn normalize_label(label: &str) -> Result<String, Error> {
    let label = normalize_text(label);
    let length = label.chars().count();
    if length == 0 || length > LABEL_MAX_CHARS {
        return Err(invalid(
            "label",
            format!("must contain 1 to {LABEL_MAX_CHARS} characters"),
        ));
    }
    check_one_line("label", &label)?;
    check_no_comma("label", &label)?;
    Ok(label)
}

pub fn normalize_project_name(name: &str) -> Result<String, Error> {
    let name = normalize_text(name);
    let length = name.chars().count();
    if length == 0 || length > PROJECT_NAME_MAX_CHARS {
        return Err(invalid(
            "project name",
            format!("must contain 1 to {PROJECT_NAME_MAX_CHARS} characters"),
        ));
    }
    check_one_line("project name", &name)?;
    check_no_comma("project name", &name)?;
    Ok(name)
}

/// A person's display name in a project (sharing design §6.7).
pub fn normalize_display_name(name: &str) -> Result<String, Error> {
    let name = normalize_text(name);
    let length = name.chars().count();
    if length == 0 || length > DISPLAY_NAME_MAX_CHARS {
        return Err(invalid(
            "display name",
            format!("must contain 1 to {DISPLAY_NAME_MAX_CHARS} characters"),
        ));
    }
    check_one_line("display name", &name)?;
    Ok(name)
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

pub fn validate_label_count(count: usize) -> Result<(), Error> {
    if count > LABELS_MAX_PER_TASK {
        return Err(invalid(
            "labels",
            format!("a task can have at most {LABELS_MAX_PER_TASK} labels"),
        ));
    }
    Ok(())
}

/// Refuses line breaks and the characters of categories Cc, Cf, Zl and Zp,
/// which are invisible or control a terminal, except the zero-width joiner
/// and non-joiner, which Persian, Indic scripts and compound emoji need.
fn check_one_line(field: &'static str, text: &str) -> Result<(), Error> {
    if text.contains(['\n', '\r']) {
        return Err(invalid(field, "must be on one line"));
    }
    let refused = text.chars().find(|&character| {
        !matches!(character, '\u{200c}' | '\u{200d}')
            && matches!(
                get_general_category(character),
                GeneralCategory::Control
                    | GeneralCategory::Format
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
            )
    });
    match refused {
        Some(character) => Err(invalid(
            field,
            format!(
                "must not contain U+{:04X}, a control or invisible character",
                u32::from(character)
            ),
        )),
        None => Ok(()),
    }
}

/// A comma is kept free to separate names in a list of them.
fn check_no_comma(field: &'static str, text: &str) -> Result<(), Error> {
    if text.contains(',') {
        return Err(invalid(field, "must not contain a comma"));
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

    use super::{
        fold_name, normalize_display_name, normalize_label, normalize_project_name, normalize_text,
        normalize_title,
    };
    use crate::{Error, parse_due_date};

    fn reason(result: Result<String, Error>) -> String {
        match result {
            Err(Error::InvalidField { reason, .. }) => reason,
            other => panic!("expected an invalid field, got {other:?}"),
        }
    }

    #[test]
    fn title_boundaries_count_characters_not_bytes() {
        assert!(normalize_title("a").is_ok());
        assert!(normalize_title(&"é".repeat(200)).is_ok());
        assert!(normalize_title("").is_err());
        assert!(normalize_title(&"é".repeat(201)).is_err());
    }

    #[test]
    fn titles_must_be_on_one_line() {
        assert!(normalize_title("first\nsecond").is_err());
        assert!(normalize_title("first\rsecond").is_err());
        assert!(normalize_title("first\r\nsecond").is_err());
    }

    #[test]
    fn one_text_has_one_spelling() {
        let precomposed = "Caf\u{e9}";
        let combining = "Cafe\u{301}";
        assert_ne!(precomposed, combining);
        for normalize in [
            normalize_title,
            normalize_label,
            normalize_project_name,
            normalize_display_name,
        ] {
            assert_eq!(
                normalize(combining).expect("valid"),
                normalize(precomposed).expect("valid")
            );
            assert_eq!(normalize(combining).expect("valid"), precomposed);
        }
        assert_eq!(normalize_text(combining), precomposed);
    }

    #[test]
    fn whitespace_at_the_ends_is_removed() {
        assert_eq!(normalize_title("  Buy milk \t").expect("valid"), "Buy milk");
        assert_eq!(normalize_label(" bug ").expect("valid"), "bug");
        assert_eq!(normalize_label("\ttab").expect("valid"), "tab");
        assert_eq!(
            normalize_project_name("\u{3000}Work\u{a0}").expect("valid"),
            "Work"
        );
        assert_eq!(normalize_display_name(" Dana ").expect("valid"), "Dana");
        assert!(normalize_title("   ").is_err(), "only spaces is empty");
    }

    #[test]
    fn lengths_are_counted_after_normalizing() {
        // 200 "e" plus combining accents are 400 characters as typed and 200
        // after NFC; the spaces around them are removed.
        let typed = format!("  {}  ", "e\u{301}".repeat(200));
        assert_eq!(
            normalize_title(&typed)
                .expect("200 characters")
                .chars()
                .count(),
            200
        );
        let label = format!(" {} ", "e\u{301}".repeat(50));
        assert!(normalize_label(&label).is_ok());
        let name = "e\u{301}".repeat(100);
        assert!(normalize_project_name(&name).is_ok());
        let person = "e\u{301}".repeat(50);
        assert!(normalize_display_name(&person).is_ok());
    }

    #[test]
    fn one_line_fields_refuse_control_format_and_separator_characters() {
        for (text, code) in [
            ("a\tb", "U+0009"),
            ("a\u{1b}b", "U+001B"),
            ("a\u{7f}b", "U+007F"),
            ("a\u{85}b", "U+0085"),
            ("a\u{200b}b", "U+200B"),
            ("a\u{200e}b", "U+200E"),
            ("a\u{202e}b", "U+202E"),
            ("a\u{2066}b", "U+2066"),
            ("a\u{feff}b", "U+FEFF"),
            ("a\u{e0041}b", "U+E0041"),
            ("a\u{2028}b", "U+2028"),
            ("a\u{2029}b", "U+2029"),
        ] {
            for normalize in [
                normalize_title,
                normalize_label,
                normalize_project_name,
                normalize_display_name,
            ] {
                let reason = reason(normalize(text));
                assert!(
                    reason.contains(code),
                    "{text:?} should be refused naming {code}, got {reason:?}"
                );
            }
        }
    }

    #[test]
    fn the_two_joiners_are_accepted() {
        // Persian "mikhāham" (I want), spelled with a zero-width non-joiner.
        let persian = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
        // A family emoji, joined with zero-width joiners.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        for text in [persian, family] {
            assert_eq!(normalize_title(text).expect("valid"), text);
            assert_eq!(normalize_label(text).expect("valid"), text);
            assert_eq!(normalize_project_name(text).expect("valid"), text);
            assert_eq!(normalize_display_name(text).expect("valid"), text);
        }
    }

    #[test]
    fn other_scripts_are_accepted() {
        for text in ["東京の仕事", "עבודה", "Работа", "काम"] {
            assert_eq!(normalize_title(text).expect("valid"), text);
            assert_eq!(normalize_label(text).expect("valid"), text);
            assert_eq!(normalize_project_name(text).expect("valid"), text);
            assert_eq!(normalize_display_name(text).expect("valid"), text);
        }
    }

    #[test]
    fn labels_and_project_names_refuse_a_comma() {
        assert!(reason(normalize_label("a,b")).contains("comma"));
        assert!(reason(normalize_project_name("a,b")).contains("comma"));
        assert!(normalize_title("a, b").is_ok());
        assert!(normalize_display_name("Public, Dana").is_ok());
    }

    #[test]
    fn names_fold_to_one_value_whatever_the_case_or_spelling() {
        assert_eq!(fold_name("Café"), fold_name("CAFE\u{301}"));
        assert_eq!(fold_name(" Dup "), fold_name("dup"));
        assert_ne!(fold_name("ß"), fold_name("SS"));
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
        for label in ["work", "two words", "☃", "a", " a "] {
            assert!(
                normalize_label(label).is_ok(),
                "label {label:?} should be valid"
            );
        }
        for label in ["", " ", "multi\nline", "a,b"] {
            assert!(
                normalize_label(label).is_err(),
                "label {label:?} should be invalid"
            );
        }
    }

    #[test]
    fn display_names_are_short_and_on_one_line() {
        for name in ["Dana", "Dana Q. Public", "☃", &"é".repeat(50), " Dana"] {
            assert!(
                normalize_display_name(name).is_ok(),
                "name {name:?} should be valid"
            );
        }
        for name in ["", " ", "Da\nna", "Da\rna", &"é".repeat(51)] {
            assert!(
                normalize_display_name(name).is_err(),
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
                normalize_display_name(name).is_err(),
                "name {name:?} should be invalid"
            );
        }
    }
}
