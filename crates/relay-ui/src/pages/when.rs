//! Times as text, in UTC.

use relay_api::Time;

/// `12:04:31.250`
pub(super) fn clock(time: Time) -> String {
    let ms = time.0.rem_euclid(86_400_000);
    let second = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        second / 3600,
        second / 60 % 60,
        second % 60,
        ms % 1000
    )
}

/// `2026-12-27 12:04:31 UTC`
pub(super) fn date_time(time: Time) -> String {
    // Howard Hinnant's way from a day number to a date of the calendar.
    let days = time.0.div_euclid(86_400_000) + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let clock = clock(time);
    format!("{year}-{month:02}-{day:02} {} UTC", &clock[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_in_utc() {
        assert_eq!(date_time(Time(0)), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            date_time(Time(1_798_373_071_250)),
            "2026-12-27 12:04:31 UTC"
        );
        assert_eq!(clock(Time(1_798_373_071_250)), "12:04:31.250");
    }
}
