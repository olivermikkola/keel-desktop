//! Clock times for Keelbot jobs: "every day at 08:05", in the computer's own time zone.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, Days, Duration, LocalResult, NaiveTime, TimeZone, Weekday};

/// Accepts `8:05` or `08:05` and returns `08:05`.
pub fn normalize_time(raw: &str) -> Result<String> {
    Ok(parse_time(raw)?.format("%H:%M").to_string())
}

fn parse_time(raw: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(raw.trim(), "%H:%M")
        .with_context(|| format!("\"{}\" is not a time of day such as 08:05", raw.trim()))
}

/// The first `daily_at` strictly after `now` (both epoch seconds) in `zone`,
/// on a day that `runs_on` accepts.
///
/// Works from the calendar, not by adding 24 hours, so the job stays at the
/// same clock time when summer time starts or ends.
pub fn next_daily_run<Tz: TimeZone>(
    zone: &Tz,
    now: u64,
    daily_at: &str,
    runs_on: impl Fn(Weekday) -> bool,
) -> Result<u64> {
    let time = parse_time(daily_at)?;
    let now = i64::try_from(now).context("time out of range")?;
    let today = zone
        .timestamp_opt(now, 0)
        .single()
        .context("time out of range")?
        .date_naive();
    // Eight days covers one chosen day a week plus today's time having passed.
    for offset in 0..8 {
        let Some(date) = today.checked_add_days(Days::new(offset)) else {
            break;
        };
        if !runs_on(date.weekday()) {
            continue;
        }
        let wanted = date.and_time(time);
        let at: Option<DateTime<Tz>> = match zone.from_local_datetime(&wanted) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(at),
            // The clock skips this time tonight: run one hour later on the clock.
            LocalResult::None => zone
                .from_local_datetime(&(wanted + Duration::hours(1)))
                .earliest(),
        };
        if let Some(at) = at.map(|at| at.timestamp()).filter(|at| *at > now) {
            return u64::try_from(at).context("time out of range");
        }
    }
    bail!("Could not find the next time for {daily_at}")
}

/// What an unattended job is told, because the model has no clock and nobody
/// is there to answer it.
pub fn unattended_note<Tz: TimeZone>(now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    format!(
        "This is a scheduled job and nobody is watching it run. It is {} on the user's computer. Do the job now and finish with the result itself, most important first. Do not ask questions or offer to continue. If something could not be done, say so plainly.",
        now.format("%A %-d %B %Y, %H:%M")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Helsinki;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        Helsinki
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .earliest()
            .unwrap()
            .timestamp() as u64
    }

    fn next(now: u64, time: &str, weekdays: bool) -> u64 {
        next_daily_run(&Helsinki, now, time, |day| {
            !weekdays || day.number_from_monday() < 6
        })
        .unwrap()
    }

    #[test]
    fn runs_today_if_the_time_is_ahead_and_tomorrow_if_not() {
        assert_eq!(
            next(at(2026, 12, 23, 7, 0), "08:05", false),
            at(2026, 12, 23, 8, 5)
        );
        assert_eq!(
            next(at(2026, 12, 23, 8, 5), "08:05", false),
            at(2026, 12, 24, 8, 5)
        );
        assert_eq!(
            next(at(2026, 12, 31, 12, 0), "8:05", false),
            at(2027, 1, 1, 8, 5)
        );
    }

    #[test]
    fn one_chosen_day_comes_once_a_week() {
        let next = |now| next_daily_run(&Helsinki, now, "08:05", |day| day == Weekday::Wed);
        // 2026-12-23 is a Wednesday.
        let wednesday = at(2026, 12, 23, 8, 5);
        assert_eq!(next(at(2026, 12, 23, 7, 0)).unwrap(), wednesday);
        assert_eq!(next(wednesday).unwrap(), at(2026, 12, 30, 8, 5));
    }

    #[test]
    fn weekdays_skip_the_weekend() {
        // 2026-12-25 is a Friday.
        assert_eq!(
            next(at(2026, 12, 25, 9, 0), "08:05", true),
            at(2026, 12, 28, 8, 5)
        );
        assert_eq!(
            next(at(2026, 12, 26, 7, 0), "08:05", true),
            at(2026, 12, 28, 8, 5)
        );
    }

    #[test]
    fn keeps_the_clock_time_when_summer_time_changes() {
        // Clocks go forward on 2027-03-28 and back on 2027-10-31 in Finland.
        let before = at(2027, 3, 27, 8, 5);
        let after = next(before, "08:05", false);
        assert_eq!(after, at(2027, 3, 28, 8, 5));
        assert_eq!(after - before, 23 * 3600);
        let before = at(2027, 10, 30, 8, 5);
        assert_eq!(next(before, "08:05", false) - before, 25 * 3600);
        // 03:30 does not exist on the spring night, and exists twice in autumn.
        assert_eq!(
            next(at(2027, 3, 28, 1, 0), "03:30", false),
            at(2027, 3, 28, 4, 30)
        );
        let first = next(at(2027, 10, 31, 1, 0), "03:30", false);
        assert_eq!(next(first, "03:30", false), at(2027, 11, 1, 3, 30));
    }

    #[test]
    fn refuses_times_that_are_not_times() {
        for bad in ["", "25:00", "08.05", "soon", "08:61"] {
            assert!(normalize_time(bad).is_err(), "{bad}");
        }
        assert_eq!(normalize_time(" 8:05 ").unwrap(), "08:05");
    }

    #[test]
    fn note_tells_the_model_the_day_and_time() {
        let note = unattended_note(&Helsinki.with_ymd_and_hms(2026, 12, 23, 8, 5, 0).unwrap());
        assert!(note.contains("Wednesday 23 December 2026, 08:05"), "{note}");
    }
}
