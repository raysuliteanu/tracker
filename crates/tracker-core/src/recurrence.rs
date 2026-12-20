//! Recurring tasks: rules such as weekly on Monday, the next due date after
//! one is done, and occurrence IDs every device derives alike (§6.4).

use std::collections::BTreeSet;

use jiff::{
    Span,
    civil::{Date, Weekday as CivilWeekday},
};
use serde::{Deserialize, Serialize};

use crate::{Error, TaskId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    fn from_civil(weekday: CivilWeekday) -> Self {
        match weekday {
            CivilWeekday::Monday => Self::Monday,
            CivilWeekday::Tuesday => Self::Tuesday,
            CivilWeekday::Wednesday => Self::Wednesday,
            CivilWeekday::Thursday => Self::Thursday,
            CivilWeekday::Friday => Self::Friday,
            CivilWeekday::Saturday => Self::Saturday,
            CivilWeekday::Sunday => Self::Sunday,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecurrenceRule {
    Daily,
    Weekly { weekdays: BTreeSet<Weekday> },
    Monthly { day: u8 },
    EveryNDays { days: u32 },
}

/// Derives the stable task ID for a parent's occurrence on a due date.
pub fn occurrence_id(parent: TaskId, due: Date) -> TaskId {
    TaskId::from(uuid::Uuid::new_v5(
        &parent.into_uuid(),
        due.to_string().as_bytes(),
    ))
}

/// Returns the first scheduled date strictly after the given date.
/// Monthly dates clamp to the last day of shorter months.
pub fn next_due_date(rule: &RecurrenceRule, after: Date) -> Result<Date, Error> {
    validate_recurrence(rule)?;
    match rule {
        RecurrenceRule::Daily => add_days(after, 1),
        RecurrenceRule::Weekly { weekdays } => {
            for offset in 1..=7 {
                let candidate = add_days(after, offset)?;
                if weekdays.contains(&Weekday::from_civil(candidate.weekday())) {
                    return Ok(candidate);
                }
            }
            Err(invalid("weekly rule has no matching weekday"))
        }
        RecurrenceRule::Monthly { day } => {
            let current = monthly_date(after, *day)?;
            if current > after {
                return Ok(current);
            }
            let next_month = after
                .first_of_month()
                .checked_add(Span::new().months(1))
                .map_err(|error| invalid(error.to_string()))?;
            monthly_date(next_month, *day)
        }
        RecurrenceRule::EveryNDays { days } => add_days(after, i64::from(*days)),
    }
}

pub fn validate_recurrence(rule: &RecurrenceRule) -> Result<(), Error> {
    match rule {
        RecurrenceRule::Weekly { weekdays } if weekdays.is_empty() => {
            Err(invalid("weekly rule must select at least one weekday"))
        }
        RecurrenceRule::Monthly { day } if !(1..=31).contains(day) => {
            Err(invalid("monthly day must be between 1 and 31"))
        }
        RecurrenceRule::EveryNDays { days: 0 } => {
            Err(invalid("day interval must be greater than zero"))
        }
        _ => Ok(()),
    }
}

fn monthly_date(month: Date, day: u8) -> Result<Date, Error> {
    let day = day.min(month.days_in_month() as u8);
    Date::new(month.year(), month.month(), day as i8).map_err(|error| invalid(error.to_string()))
}

fn add_days(date: Date, days: i64) -> Result<Date, Error> {
    date.checked_add(Span::new().days(days))
        .map_err(|error| invalid(error.to_string()))
}

fn invalid(reason: impl Into<String>) -> Error {
    Error::InvalidField {
        field: "recurrence",
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    #[test]
    fn occurrence_ids_are_deterministic_and_scoped() {
        let parent = TaskId::from_bytes([1; 16]);
        let due = date(2026, 12, 14);
        assert_eq!(occurrence_id(parent, due), occurrence_id(parent, due));
        assert_ne!(
            occurrence_id(parent, due),
            occurrence_id(parent, date(2026, 12, 15))
        );
        assert_ne!(
            occurrence_id(parent, due),
            occurrence_id(TaskId::from_bytes([2; 16]), due)
        );
    }

    #[test]
    fn next_due_dates_cover_every_rule_and_calendar_boundaries() {
        let cases = [
            (
                RecurrenceRule::Daily,
                date(2026, 12, 13),
                date(2026, 12, 14),
            ),
            (
                RecurrenceRule::EveryNDays { days: 10 },
                date(2026, 12, 13),
                date(2026, 12, 23),
            ),
            (
                RecurrenceRule::Weekly {
                    weekdays: BTreeSet::from([Weekday::Monday, Weekday::Friday]),
                },
                date(2026, 12, 16),
                date(2026, 12, 18),
            ),
            (
                RecurrenceRule::Weekly {
                    weekdays: BTreeSet::from([Weekday::Monday, Weekday::Friday]),
                },
                date(2026, 12, 18),
                date(2026, 12, 21),
            ),
            (
                RecurrenceRule::Monthly { day: 31 },
                date(2026, 1, 30),
                date(2026, 1, 31),
            ),
            (
                RecurrenceRule::Monthly { day: 31 },
                date(2026, 1, 31),
                date(2026, 2, 28),
            ),
            (
                RecurrenceRule::Monthly { day: 31 },
                date(2026, 2, 28),
                date(2026, 3, 31),
            ),
            (
                RecurrenceRule::Monthly { day: 29 },
                date(2028, 1, 31),
                date(2028, 2, 29),
            ),
            (
                RecurrenceRule::Monthly { day: 29 },
                date(2028, 2, 29),
                date(2028, 3, 29),
            ),
            (
                RecurrenceRule::Monthly { day: 29 },
                date(2027, 1, 31),
                date(2027, 2, 28),
            ),
        ];

        for (rule, completion, expected) in cases {
            assert_eq!(
                next_due_date(&rule, completion).expect("valid recurrence"),
                expected,
                "{rule:?} after {completion}"
            );
        }
    }

    #[test]
    fn invalid_rules_are_rejected() {
        for rule in [
            RecurrenceRule::Weekly {
                weekdays: BTreeSet::new(),
            },
            RecurrenceRule::Monthly { day: 0 },
            RecurrenceRule::Monthly { day: 32 },
            RecurrenceRule::EveryNDays { days: 0 },
        ] {
            assert!(
                next_due_date(&rule, date(2026, 12, 13)).is_err(),
                "{rule:?}"
            );
        }
    }
}
