//! Dates and times as people type and read them, in the `date_format`
//! setting and the local time zone. JSON output keeps ISO dates and UTC.

use anyhow::Context as _;

/// The `date_format` setting, read once per process.
pub fn date_format() -> tracker_core::DateFormat {
    static FORMAT: std::sync::OnceLock<tracker_core::DateFormat> = std::sync::OnceLock::new();
    *FORMAT.get_or_init(|| {
        tracker_store::StorePaths::discover()
            .ok()
            .and_then(|paths| crate::config::Config::load(&paths).ok())
            .map(|config| config.date_format())
            .unwrap_or_default()
    })
}

/// A date for people, in the `date_format` setting.
pub fn format_date(date: jiff::civil::Date) -> String {
    date_format().format(date)
}

/// A stored UTC time in Unix milliseconds, for people: in the local time
/// zone, with its offset so the conversion is unambiguous.
pub fn format_timestamp(value: u64) -> anyhow::Result<String> {
    let milliseconds =
        i64::try_from(value).context("task timestamp exceeds the supported range")?;
    let local = jiff::Timestamp::from_millisecond(milliseconds)
        .context("task timestamp is outside the supported range")?
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    Ok(format!(
        "{} {}",
        format_date(local.date()),
        local.strftime("%H:%M:%S %:z")
    ))
}

/// A date a person typed: relative, in the `date_format` setting, or ISO,
/// resolved against today in the local time zone.
pub fn parse_due(value: &str) -> anyhow::Result<jiff::civil::Date> {
    let today = jiff::ZonedDateTime::now().date();
    Ok(tracker_core::parse_date_input(value, today, date_format())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_due_dates_resolve_against_today() {
        let today = jiff::ZonedDateTime::now().date();
        let due = parse_due("3d").expect("relative date");
        assert_eq!(today.until(due).expect("span").get_days(), 3);
        assert!(parse_due("someday").is_err());
    }
}
