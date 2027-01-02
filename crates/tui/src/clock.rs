//! The time of day, as the user wants to read it.

use jiff::ZonedDateTime;

/// How the hours count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hours {
    /// `10:42 PM`.
    Twelve,
    /// `22:42`.
    TwentyFour,
}

impl Hours {
    /// The time in the time zone of `now`.
    pub(crate) fn time(self, now: &ZonedDateTime) -> String {
        let format = match self {
            Self::Twelve => "%-I:%M %p",
            Self::TwentyFour => "%H:%M",
        };
        now.strftime(format).to_string()
    }

    /// The time, then the day, such as `10:42 PM Fri 1`.
    pub(crate) fn time_and_day(self, now: &ZonedDateTime) -> String {
        format!("{} {}", self.time(now), now.strftime("%a %-d"))
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    #[test]
    fn the_time_reads_as_set() {
        let at = |hour| {
            let day = date(2027, 1, 1).at(hour, 5, 0, 0);
            day.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap()
        };
        for (hours, hour, want) in [
            (Hours::Twelve, 0, "12:05 AM Fri 1"),
            (Hours::Twelve, 22, "10:05 PM Fri 1"),
            (Hours::TwentyFour, 0, "00:05 Fri 1"),
            (Hours::TwentyFour, 22, "22:05 Fri 1"),
        ] {
            assert_eq!(hours.time_and_day(&at(hour)), want);
        }
    }
}
