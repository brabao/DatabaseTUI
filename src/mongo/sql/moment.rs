//! The dates written in a `SELECT`.

use std::fmt;

use jiff::civil::{date, DateTime};
use jiff::tz::Offset;
use jiff::{SignedDuration, Timestamp};

const EPOCH: DateTime = date(1970, 1, 1).at(0, 0, 0, 0);

/// A moment as MongoDB holds it: milliseconds since the start of 1970, in UTC.
///
/// A [`Timestamp`] ends on 9999-12-30, and the day after it is what many people
/// write for "with no end". So this one is counted on the calendar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Moment(i64);

impl Moment {
    /// When a clock with this `offset` shows `time`, which has whole milliseconds.
    pub(super) fn new(time: DateTime, offset: Offset) -> Moment {
        let since = time.duration_since(EPOCH) - SignedDuration::from_secs(offset.seconds().into());
        // A calendar of 20,000 years has fewer than 2^50 milliseconds.
        Moment(since.as_secs() * 1_000 + i64::from(since.subsec_millis()))
    }

    /// Whether the `ISODate` of the shell takes it.
    pub(super) fn is_iso_date(self) -> bool {
        Timestamp::from_millisecond(self.0).is_ok()
    }
}

/// As `Date` of JavaScript reads it, in UTC: `2026-01-31T10:30:00Z`.
impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let since = SignedDuration::from_millis(self.0);
        if let Ok(time) = EPOCH.checked_add(since) {
            return write!(f, "{time}Z");
        }
        // The first day of 10000, by the offset of the last of 9999. The calendar is
        // the same every 400 years.
        let cycle = SignedDuration::from_hours(146_097 * 24);
        let time = EPOCH.saturating_add(since - cycle);
        let text = time.to_string();
        write!(f, "+0{}{}Z", i32::from(time.year()) + 400, &text[4..])
    }
}

impl fmt::Debug for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
