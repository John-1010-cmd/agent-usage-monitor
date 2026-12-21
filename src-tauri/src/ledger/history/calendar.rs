use crate::{
    dashboard::ReadError::{self, InvalidRequest},
    monitor::{Range, Scope},
};
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, TimeDelta, Weekday};

pub(super) const HOUR: i64 = 3_600_000;
pub(super) const DAY: i64 = 24 * HOUR;

#[derive(Clone, Copy)]
pub(super) enum Zone {
    Utc,
    Shanghai,
    NewYork,
}

impl Zone {
    pub(super) fn parse(name: &str) -> Result<Self, ReadError> {
        match name {
            "UTC" => Ok(Self::Utc),
            "Asia/Shanghai" => Ok(Self::Shanghai),
            "America/New_York" => Ok(Self::NewYork),
            _ => Err(InvalidRequest),
        }
    }
    fn local(self, ms: i64) -> Result<NaiveDateTime, ReadError> {
        let utc = DateTime::from_timestamp_millis(ms)
            .ok_or(InvalidRequest)?
            .naive_utc();
        let hours = match self {
            Self::Utc => 0,
            Self::Shanghai => 8,
            Self::NewYork => {
                // US Energy Policy Act 2005, effective 2007: 02:00 EST in March, 02:00 EDT in November.
                let transition = |month, nth, hour| {
                    NaiveDate::from_weekday_of_month_opt(utc.year(), month, Weekday::Sun, nth)
                        .and_then(|d| d.and_hms_opt(hour, 0, 0))
                        .ok_or(InvalidRequest)
                };
                if (transition(3, 2, 7)?..transition(11, 1, 6)?).contains(&utc) {
                    -4
                } else {
                    -5
                }
            }
        };
        let local = utc
            .checked_add_signed(TimeDelta::hours(hours))
            .ok_or(InvalidRequest)?;
        let years = match self {
            Self::Utc => 1..=9999,
            Self::Shanghai => 1992..=2099,
            Self::NewYork => 2007..=2099,
        };
        years
            .contains(&local.year())
            .then_some(local)
            .ok_or(InvalidRequest)
    }
    fn resolve(self, local: NaiveDateTime) -> Result<i64, ReadError> {
        let offsets: &[i64] = match self {
            Self::Utc => &[0],
            Self::Shanghai => &[8],
            Self::NewYork => &[-4, -5],
        };
        let mut candidates = offsets
            .iter()
            .map(|h| local.and_utc().timestamp_millis() - h * HOUR)
            .filter(|ms| self.local(*ms) == Ok(local));
        let first = candidates.next().ok_or(InvalidRequest)?;
        if candidates.next().is_some() {
            return Err(InvalidRequest);
        }
        Ok(first)
    }
    fn parse_time(self, input: &str) -> Result<i64, ReadError> {
        if input.len() == 16 {
            let local = NaiveDateTime::parse_from_str(input, "%Y-%m-%dT%H:%M")
                .map_err(|_| InvalidRequest)?;
            if local.format("%Y-%m-%dT%H:%M").to_string() != input {
                return Err(InvalidRequest);
            }
            return self.resolve(local);
        }
        if !matches!(input.as_bytes().get(10), Some(b'T' | b't')) {
            return Err(InvalidRequest);
        }
        let dt = DateTime::parse_from_rfc3339(input).map_err(|_| InvalidRequest)?;
        // For integer event times, both half-open boundaries round up to the next millisecond.
        Ok(dt.timestamp_millis()
            + i64::from(!dt.timestamp_subsec_nanos().is_multiple_of(1_000_000)))
    }
    pub(super) fn bucket(self, time: i64, hourly: bool) -> Result<i64, ReadError> {
        // All supported offsets are whole hours; flooring UTC also preserves the fall fold.
        if hourly {
            Ok(time.div_euclid(HOUR) * HOUR)
        } else {
            self.midnight(self.local(time)?.date())
        }
    }
    fn midnight(self, date: NaiveDate) -> Result<i64, ReadError> {
        self.resolve(date.and_hms_opt(0, 0, 0).ok_or(InvalidRequest)?)
    }
}

/// UTC years 0001–9999, Shanghai 1992–2099 and New York 2007–2099 (current rules).
/// Repeated or skipped local minutes require a timestamp with explicit offset.
pub fn bounds(scope: &Scope, now_ms: i64) -> Result<(i64, i64), ReadError> {
    let zone = Zone::parse(&scope.zone)?;
    let (start, end) = match &scope.range {
        Range::Today => (zone.midnight(zone.local(now_ms)?.date())?, now_ms),
        Range::Days {
            days: days @ (7 | 14 | 30),
        } => {
            let date = zone
                .local(now_ms)?
                .date()
                .checked_sub_days(Days::new(u64::from(*days) - 1))
                .ok_or(InvalidRequest)?;
            (zone.midnight(date)?, now_ms)
        }
        Range::Days { .. } => return Err(InvalidRequest),
        Range::Last24h => (now_ms.checked_sub(DAY).ok_or(InvalidRequest)?, now_ms),
        Range::Custom { start, end } => (
            zone.parse_time(start)?,
            end.as_deref()
                .map(|value| zone.parse_time(value))
                .transpose()?
                .unwrap_or(now_ms),
        ),
    };
    zone.local(start)?;
    zone.local(end)?;
    if start > end || (start == end && matches!(scope.range, Range::Custom { .. })) {
        return Err(InvalidRequest);
    }
    Ok((start, end))
}
