//! Recurrence rules as people type them: `daily`, `weekly:mon,wed`,
//! `monthly:31` or `every:3`.

use std::collections::BTreeSet;

use tracker_core::{RecurrenceRule, Weekday, validate_recurrence};

use crate::error::AppError;

pub fn parse_recurrence(value: &str) -> anyhow::Result<RecurrenceRule> {
    let rule = match value {
        "daily" => RecurrenceRule::Daily,
        _ if value.starts_with("weekly:") => RecurrenceRule::Weekly {
            weekdays: value["weekly:".len()..]
                .split(',')
                .map(|weekday| match weekday {
                    "mon" => Ok(Weekday::Monday),
                    "tue" => Ok(Weekday::Tuesday),
                    "wed" => Ok(Weekday::Wednesday),
                    "thu" => Ok(Weekday::Thursday),
                    "fri" => Ok(Weekday::Friday),
                    "sat" => Ok(Weekday::Saturday),
                    "sun" => Ok(Weekday::Sunday),
                    _ => Err(AppError::usage(format!(
                        "unknown weekday {weekday:?}; expected mon, tue, wed, thu, fri, sat, or sun"
                    ))),
                })
                .collect::<Result<BTreeSet<_>, _>>()?,
        },
        _ if value.starts_with("monthly:") => RecurrenceRule::Monthly {
            day: value["monthly:".len()..]
                .parse()
                .map_err(|_| AppError::usage("monthly recurrence day must be an integer"))?,
        },
        _ if value.starts_with("every:") => RecurrenceRule::EveryNDays {
            days: value["every:".len()..]
                .parse()
                .map_err(|_| AppError::usage("recurrence interval must be an integer"))?,
        },
        _ => {
            return Err(AppError::usage(
                "expected daily, weekly:<weekdays>, monthly:<day>, or every:<days>",
            )
            .into());
        }
    };
    validate_recurrence(&rule)?;
    Ok(rule)
}

/// A rule as a person would type it, the inverse of `parse_recurrence`.
pub fn recurrence_input(rule: &RecurrenceRule) -> String {
    match rule {
        RecurrenceRule::Daily => "daily".to_owned(),
        RecurrenceRule::Weekly { weekdays } => format!(
            "weekly:{}",
            weekdays
                .iter()
                .map(|weekday| match weekday {
                    Weekday::Monday => "mon",
                    Weekday::Tuesday => "tue",
                    Weekday::Wednesday => "wed",
                    Weekday::Thursday => "thu",
                    Weekday::Friday => "fri",
                    Weekday::Saturday => "sat",
                    Weekday::Sunday => "sun",
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
        RecurrenceRule::Monthly { day } => format!("monthly:{day}"),
        RecurrenceRule::EveryNDays { days } => format!("every:{days}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_parses_and_bad_input_is_a_usage_error() {
        assert_eq!(
            parse_recurrence("daily").expect("daily"),
            RecurrenceRule::Daily
        );
        assert_eq!(
            parse_recurrence("weekly:mon,fri").expect("weekly"),
            RecurrenceRule::Weekly {
                weekdays: BTreeSet::from([Weekday::Monday, Weekday::Friday])
            }
        );
        assert_eq!(
            parse_recurrence("every:3").expect("every"),
            RecurrenceRule::EveryNDays { days: 3 }
        );
        for text in ["daily", "weekly:mon,fri", "monthly:31", "every:3"] {
            let rule = parse_recurrence(text).expect("parses");
            assert_eq!(recurrence_input(&rule), text);
        }
        let error = parse_recurrence("weekly:xyz").expect_err("bad weekday");
        assert!(matches!(
            error.downcast_ref::<AppError>(),
            Some(AppError::Usage(_))
        ));
    }
}
