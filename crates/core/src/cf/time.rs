//! CF time coordinates: `<unit> since <reference>` with every CF calendar.
//!
//! Dates are converted to a calendar-specific day count, offset, and
//! converted back, so no calendar ever goes through another's rules.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Calendar {
    /// `standard`/`gregorian`: Julian before 1582-10-15, Gregorian after.
    Standard,
    ProlepticGregorian,
    Julian,
    /// `noleap` / `365_day`
    NoLeap,
    /// `all_leap` / `366_day`
    AllLeap,
    /// `360_day`: twelve 30-day months.
    Day360,
    /// `none`: no calendar; values are shown as offsets.
    None,
}

impl Calendar {
    pub fn parse(s: &str) -> Option<Calendar> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "" | "standard" | "gregorian" | "mixed" => Calendar::Standard,
            "proleptic_gregorian" => Calendar::ProlepticGregorian,
            "julian" => Calendar::Julian,
            "noleap" | "365_day" | "no_leap" => Calendar::NoLeap,
            "all_leap" | "366_day" => Calendar::AllLeap,
            "360_day" => Calendar::Day360,
            "none" => Calendar::None,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Calendar::Standard => "standard",
            Calendar::ProlepticGregorian => "proleptic_gregorian",
            Calendar::Julian => "julian",
            Calendar::NoLeap => "noleap",
            Calendar::AllLeap => "all_leap",
            Calendar::Day360 => "360_day",
            Calendar::None => "none",
        }
    }

    fn is_leap(self, y: i64) -> bool {
        match self {
            Calendar::ProlepticGregorian => gregorian_leap(y),
            Calendar::Julian => y.rem_euclid(4) == 0,
            Calendar::Standard => {
                if y > 1582 {
                    gregorian_leap(y)
                } else {
                    y.rem_euclid(4) == 0
                }
            }
            Calendar::AllLeap => true,
            Calendar::NoLeap | Calendar::Day360 | Calendar::None => false,
        }
    }

    pub fn days_in_month(self, y: i64, m: u32) -> u32 {
        if self == Calendar::Day360 {
            return 30;
        }
        match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ => {
                if self.is_leap(y) {
                    29
                } else {
                    28
                }
            }
        }
    }

    /// Day number of a date (arbitrary epoch, consistent per calendar).
    fn day_number(self, y: i64, m: u32, d: u32) -> i64 {
        match self {
            Calendar::ProlepticGregorian => jdn_gregorian(y, m, d),
            Calendar::Julian => jdn_julian(y, m, d),
            Calendar::Standard => {
                if (y, m, d) >= (1582, 10, 15) {
                    jdn_gregorian(y, m, d)
                } else {
                    jdn_julian(y, m, d)
                }
            }
            Calendar::NoLeap => y * 365 + CUM_DAYS[(m - 1) as usize] + d as i64 - 1,
            Calendar::AllLeap => y * 366 + CUM_DAYS_LEAP[(m - 1) as usize] + d as i64 - 1,
            Calendar::Day360 | Calendar::None => y * 360 + (m as i64 - 1) * 30 + d as i64 - 1,
        }
    }

    fn date_of_day_number(self, n: i64) -> (i64, u32, u32) {
        match self {
            Calendar::ProlepticGregorian => gregorian_from_jdn(n),
            Calendar::Julian => julian_from_jdn(n),
            Calendar::Standard => {
                if n >= GREGORIAN_START_JDN {
                    gregorian_from_jdn(n)
                } else {
                    julian_from_jdn(n)
                }
            }
            Calendar::NoLeap => from_fixed_year(n, 365, &CUM_DAYS),
            Calendar::AllLeap => from_fixed_year(n, 366, &CUM_DAYS_LEAP),
            Calendar::Day360 | Calendar::None => {
                let y = n.div_euclid(360);
                let r = n.rem_euclid(360);
                (y, (r / 30) as u32 + 1, (r % 30) as u32 + 1)
            }
        }
    }
}

const CUM_DAYS: [i64; 13] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];
const CUM_DAYS_LEAP: [i64; 13] = [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366];
/// Julian Day Number of 1582-10-15 (Gregorian).
const GREGORIAN_START_JDN: i64 = 2_299_161;

fn gregorian_leap(y: i64) -> bool {
    (y.rem_euclid(4) == 0 && y.rem_euclid(100) != 0) || y.rem_euclid(400) == 0
}

fn jdn_gregorian(y: i64, m: u32, d: u32) -> i64 {
    let a = (14 - m as i64) / 12;
    let y2 = y + 4800 - a;
    let m2 = m as i64 + 12 * a - 3;
    d as i64 + (153 * m2 + 2) / 5 + 365 * y2 + y2.div_euclid(4) - y2.div_euclid(100)
        + y2.div_euclid(400)
        - 32045
}

fn jdn_julian(y: i64, m: u32, d: u32) -> i64 {
    let a = (14 - m as i64) / 12;
    let y2 = y + 4800 - a;
    let m2 = m as i64 + 12 * a - 3;
    d as i64 + (153 * m2 + 2) / 5 + 365 * y2 + y2.div_euclid(4) - 32083
}

fn gregorian_from_jdn(j: i64) -> (i64, u32, u32) {
    let a = j + 32044;
    let b = (4 * a + 3).div_euclid(146097);
    let c = a - (146097 * b).div_euclid(4);
    let d = (4 * c + 3).div_euclid(1461);
    let e = c - (1461 * d).div_euclid(4);
    let m = (5 * e + 2).div_euclid(153);
    let day = e - (153 * m + 2).div_euclid(5) + 1;
    let month = m + 3 - 12 * m.div_euclid(10);
    let year = 100 * b + d - 4800 + m.div_euclid(10);
    (year, month as u32, day as u32)
}

fn julian_from_jdn(j: i64) -> (i64, u32, u32) {
    let c = j + 32082;
    let d = (4 * c + 3).div_euclid(1461);
    let e = c - (1461 * d).div_euclid(4);
    let m = (5 * e + 2).div_euclid(153);
    let day = e - (153 * m + 2).div_euclid(5) + 1;
    let month = m + 3 - 12 * m.div_euclid(10);
    let year = d - 4800 + m.div_euclid(10);
    (year, month as u32, day as u32)
}

fn from_fixed_year(n: i64, len: i64, cum: &[i64; 13]) -> (i64, u32, u32) {
    let y = n.div_euclid(len);
    let r = n.rem_euclid(len);
    let m = (1..=12).find(|&m| r < cum[m]).unwrap_or(12);
    (y, m as u32, (r - cum[m - 1]) as u32 + 1)
}

/// A date and time in some calendar.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CalDateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: f64,
}

impl CalDateTime {
    pub fn date(year: i64, month: u32, day: u32) -> Self {
        CalDateTime {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0.0,
        }
    }

    fn seconds_of_day(&self) -> f64 {
        self.hour as f64 * 3600.0 + self.minute as f64 * 60.0 + self.second
    }

    /// Formats with as much precision as `resolution` asks for.
    pub fn format(&self, resolution: TimeResolution) -> String {
        let date = if self.year < 0 || self.year > 9999 {
            format!("{}-{:02}-{:02}", self.year, self.month, self.day)
        } else {
            format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
        };
        match resolution {
            TimeResolution::Year => format!("{:04}", self.year),
            TimeResolution::Month => format!("{:04}-{:02}", self.year, self.month),
            TimeResolution::Day => date,
            TimeResolution::Minute => format!("{date} {:02}:{:02}", self.hour, self.minute),
            TimeResolution::Second => format!(
                "{date} {:02}:{:02}:{:02}",
                self.hour,
                self.minute,
                self.second.floor() as u32
            ),
            TimeResolution::SubSecond => {
                format!(
                    "{date} {:02}:{:02}:{:06.3}",
                    self.hour, self.minute, self.second
                )
            }
        }
    }

    /// Finest resolution needed to show this value without losing information.
    pub fn natural_resolution(&self) -> TimeResolution {
        if self.second.fract().abs() > 1e-6 {
            TimeResolution::SubSecond
        } else if self.second != 0.0 {
            TimeResolution::Second
        } else if self.hour != 0 || self.minute != 0 {
            TimeResolution::Minute
        } else {
            TimeResolution::Day
        }
    }
}

impl fmt::Display for CalDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(self.natural_resolution()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TimeResolution {
    Year,
    Month,
    Day,
    Minute,
    Second,
    SubSecond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeUnit {
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    Years,
}

impl TimeUnit {
    fn parse(s: &str) -> Option<TimeUnit> {
        Some(match s.to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => TimeUnit::Seconds,
            "min" | "mins" | "minute" | "minutes" => TimeUnit::Minutes,
            "h" | "hr" | "hrs" | "hour" | "hours" => TimeUnit::Hours,
            "d" | "day" | "days" => TimeUnit::Days,
            "week" | "weeks" => TimeUnit::Weeks,
            "month" | "months" => TimeUnit::Months,
            "year" | "years" | "yr" | "yrs" => TimeUnit::Years,
            _ => return None,
        })
    }

    pub(crate) fn seconds(self) -> f64 {
        match self {
            TimeUnit::Seconds => 1.0,
            TimeUnit::Minutes => 60.0,
            TimeUnit::Hours => 3600.0,
            TimeUnit::Days => 86400.0,
            TimeUnit::Weeks => 7.0 * 86400.0,
            // UDUNITS: a year is 365.242198781 days.
            TimeUnit::Years => 365.242198781 * 86400.0,
            TimeUnit::Months => 365.242198781 * 86400.0 / 12.0,
        }
    }
}

/// Parsed CF time units with a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CfTime {
    pub unit: TimeUnit,
    pub epoch: CalDateTime,
    pub calendar: Calendar,
    /// Hours to subtract to bring the epoch to UTC (from a `+05:00` suffix).
    pub tz_offset_hours: f64,
}

impl CfTime {
    /// Parse `units` (e.g. `days since 1850-01-01 00:00:00`) and an optional
    /// `calendar` attribute. Returns `None` if `units` is not a time unit.
    pub fn parse(units: &str, calendar: Option<&str>) -> Option<CfTime> {
        let units = units.trim();
        let lower = units.to_ascii_lowercase();
        let idx = lower.find(" since ")?;
        let unit = TimeUnit::parse(units[..idx].trim())?;
        let (epoch, tz) = parse_datetime(units[idx + 7..].trim())?;
        let calendar = match calendar {
            Some(c) => Calendar::parse(c).unwrap_or(Calendar::Standard),
            None => Calendar::Standard,
        };
        Some(CfTime {
            unit,
            epoch,
            calendar,
            tz_offset_hours: tz,
        })
    }

    /// Decode a numeric time value. `None` for NaN or out-of-range values.
    pub fn decode(&self, value: f64) -> Option<CalDateTime> {
        if !value.is_finite() || value.abs() > 1e17 {
            return None;
        }
        let cal = self.calendar;
        // Calendar-month arithmetic for whole months/years: what model output
        // means by "months since"; fractional values use UDUNITS lengths.
        if matches!(self.unit, TimeUnit::Months | TimeUnit::Years)
            && (cal == Calendar::Day360 || value.fract() == 0.0)
        {
            let months = if self.unit == TimeUnit::Years {
                value * 12.0
            } else {
                value
            };
            if cal == Calendar::Day360 {
                return self.add_seconds(months * 30.0 * 86400.0);
            }
            let total = self.epoch.year * 12 + (self.epoch.month as i64 - 1) + months as i64;
            let y = total.div_euclid(12);
            let m = total.rem_euclid(12) as u32 + 1;
            let d = self.epoch.day.min(cal.days_in_month(y, m));
            let mut dt = self.epoch;
            dt.year = y;
            dt.month = m;
            dt.day = d;
            return Some(dt);
        }
        self.add_seconds(value * self.unit.seconds())
    }

    fn add_seconds(&self, secs: f64) -> Option<CalDateTime> {
        let cal = self.calendar;
        let e = &self.epoch;
        // Round to the millisecond to keep binary noise out of the display.
        let total_ms =
            ((e.seconds_of_day() - self.tz_offset_hours * 3600.0 + secs) * 1000.0).round();
        if !total_ms.is_finite() {
            return None;
        }
        let total_ms = total_ms as i128;
        let day_ms = 86_400_000i128;
        let days = total_ms.div_euclid(day_ms) as i64;
        let ms_of_day = total_ms.rem_euclid(day_ms) as i64;
        let n = cal.day_number(e.year, e.month, e.day) + days;
        let (year, month, day) = cal.date_of_day_number(n);
        let sec_total = ms_of_day as f64 / 1000.0;
        let hour = (ms_of_day / 3_600_000) as u32;
        let minute = ((ms_of_day % 3_600_000) / 60_000) as u32;
        Some(CalDateTime {
            year,
            month,
            day,
            hour,
            minute,
            second: sec_total - hour as f64 * 3600.0 - minute as f64 * 60.0,
        })
    }

    /// Seconds from the epoch to `value`, counted in this calendar (so a
    /// `noleap` year is 365 days and calendar months have their real
    /// lengths). `None` where `decode` fails.
    pub fn seconds_since_epoch(&self, value: f64) -> Option<f64> {
        let dt = self.decode(value)?;
        let cal = self.calendar;
        let e = &self.epoch;
        let days =
            cal.day_number(dt.year, dt.month, dt.day) - cal.day_number(e.year, e.month, e.day);
        Some(days as f64 * 86400.0 + dt.seconds_of_day() - e.seconds_of_day())
    }

    /// Seconds from 1970-01-01 to `value`, counted in this calendar: dates
    /// from files with different epochs line up.
    pub fn absolute_seconds(&self, value: f64) -> Option<f64> {
        let dt = self.decode(value)?;
        let cal = self.calendar;
        let days = cal.day_number(dt.year, dt.month, dt.day) - cal.day_number(1970, 1, 1);
        Some(days as f64 * 86400.0 + dt.seconds_of_day())
    }

    /// Encode a date back to a numeric value in these units (inverse of decode
    /// for second-based units).
    pub fn encode(&self, dt: &CalDateTime) -> f64 {
        let cal = self.calendar;
        let e = &self.epoch;
        let days =
            cal.day_number(dt.year, dt.month, dt.day) - cal.day_number(e.year, e.month, e.day);
        let secs = days as f64 * 86400.0 + dt.seconds_of_day() - e.seconds_of_day()
            + self.tz_offset_hours * 3600.0;
        secs / self.unit.seconds()
    }

    /// A resolution that suits a coordinate with values `step` units apart.
    pub fn resolution_for_step(&self, step: f64) -> TimeResolution {
        let secs = (step * self.unit.seconds()).abs();
        if secs == 0.0 || !secs.is_finite() {
            return TimeResolution::Minute;
        }
        if secs >= 360.0 * 86400.0 * 0.99 {
            TimeResolution::Year
        } else if secs >= 28.0 * 86400.0 {
            TimeResolution::Month
        } else if secs >= 86400.0 {
            TimeResolution::Day
        } else if secs >= 60.0 {
            TimeResolution::Minute
        } else if secs >= 1.0 {
            TimeResolution::Second
        } else {
            TimeResolution::SubSecond
        }
    }
}

/// Parse `1850-01-01`, `1850-1-1 0:0:0`, `2000-01-01T12:00:00Z`,
/// `1970-01-01 00:00:00.0 -6:00`, `1-1-1`. Returns the date and a UTC offset.
fn parse_datetime(s: &str) -> Option<(CalDateTime, f64)> {
    let s = s.trim();
    let s = s
        .strip_suffix(" UTC")
        .or_else(|| s.strip_suffix(" utc"))
        .unwrap_or(s);
    let s = s.strip_suffix('Z').unwrap_or(s);
    // Split date from the rest at 'T' or whitespace.
    let (date_part, rest) = match s.find(['T', ' ']) {
        Some(i) => (&s[..i], s[i + 1..].trim()),
        None => (s, ""),
    };
    let neg_year = date_part.starts_with('-');
    let body = if neg_year { &date_part[1..] } else { date_part };
    let mut it = body.split('-');
    let mut year: i64 = it.next()?.trim().parse().ok()?;
    if neg_year {
        year = -year;
    }
    let month: u32 = it
        .next()
        .map(|m| m.trim().parse().ok())
        .unwrap_or(Some(1))?;
    let day: u32 = it
        .next()
        .map(|d| d.trim().parse().ok())
        .unwrap_or(Some(1))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut dt = CalDateTime::date(year, month, day);
    let mut tz = 0.0;
    if !rest.is_empty() {
        let mut parts = rest.split_whitespace();
        let time = parts.next().unwrap_or("");
        // A time may carry its zone: 12:00:00+05:00 / 12:00:00-0600
        let (time, zone) = split_zone(time);
        let mut hms = time.split(':');
        dt.hour = hms.next().and_then(|h| h.parse().ok()).unwrap_or(0);
        dt.minute = hms.next().and_then(|m| m.parse().ok()).unwrap_or(0);
        dt.second = hms.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        let zone = zone.or_else(|| parts.next());
        if let Some(z) = zone {
            tz = parse_zone(z).unwrap_or(0.0);
        }
    }
    Some((dt, tz))
}

fn split_zone(time: &str) -> (&str, Option<&str>) {
    if let Some(i) = time.find(['+']) {
        return (&time[..i], Some(&time[i..]));
    }
    // A '-' after the first character of a time is a zone sign.
    if let Some(i) = time[1.min(time.len())..].find('-') {
        let i = i + 1;
        return (&time[..i], Some(&time[i..]));
    }
    (time, None)
}

fn parse_zone(z: &str) -> Option<f64> {
    let z = z.trim();
    if z.eq_ignore_ascii_case("z") || z.eq_ignore_ascii_case("utc") {
        return Some(0.0);
    }
    let (sign, body) = match z.as_bytes().first()? {
        b'+' => (1.0, &z[1..]),
        b'-' => (-1.0, &z[1..]),
        _ => (1.0, z),
    };
    let (h, m) = if let Some((h, m)) = body.split_once(':') {
        (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?)
    } else if body.len() == 4 {
        (
            body[..2].parse::<f64>().ok()?,
            body[2..].parse::<f64>().ok()?,
        )
    } else {
        (body.parse::<f64>().ok()?, 0.0)
    };
    Some(sign * (h + m / 60.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(t: &CfTime, v: f64) -> String {
        t.decode(v).unwrap().to_string()
    }

    #[test]
    fn standard_days() {
        let t = CfTime::parse("days since 1850-01-01 00:00:00", Some("standard")).unwrap();
        assert_eq!(d(&t, 0.0), "1850-01-01");
        assert_eq!(d(&t, 365.0), "1851-01-01");
        assert_eq!(d(&t, 0.5), "1850-01-01 12:00");
        // 1850-01-01 to 2000-01-01 is 54786 days.
        assert_eq!(d(&t, 54786.0), "2000-01-01");
    }

    #[test]
    fn unix_seconds() {
        let t = CfTime::parse("seconds since 1970-01-01T00:00:00Z", None).unwrap();
        assert_eq!(d(&t, 1_700_000_000.0), "2023-11-14 22:13:20");
        assert_eq!(d(&t, -86400.0), "1969-12-31");
    }

    #[test]
    fn hours_with_timezone() {
        let t = CfTime::parse("hours since 2000-01-01 00:00:00 +06:00", None).unwrap();
        assert_eq!(d(&t, 0.0), "1999-12-31 18:00");
        let t = CfTime::parse("hours since 1900-01-01 00:00:0.0", None).unwrap();
        assert_eq!(d(&t, 876_576.0), "2000-01-01");
    }

    #[test]
    fn gregorian_cutover() {
        let t = CfTime::parse("days since 1582-10-04", Some("gregorian")).unwrap();
        // The day after 1582-10-04 (Julian) is 1582-10-15 (Gregorian).
        assert_eq!(d(&t, 1.0), "1582-10-15");
        let p = CfTime::parse("days since 1582-10-04", Some("proleptic_gregorian")).unwrap();
        assert_eq!(d(&p, 1.0), "1582-10-05");
    }

    #[test]
    fn julian_calendar() {
        let t = CfTime::parse("days since 1900-01-01", Some("julian")).unwrap();
        // 1900 is a leap year in the Julian calendar.
        assert_eq!(d(&t, 59.0), "1900-02-29");
    }

    #[test]
    fn noleap_and_all_leap() {
        let t = CfTime::parse("days since 2000-01-01", Some("noleap")).unwrap();
        assert_eq!(d(&t, 59.0), "2000-03-01");
        assert_eq!(d(&t, 365.0), "2001-01-01");
        assert_eq!(d(&t, 365.0 * 100.0), "2100-01-01");
        let t = CfTime::parse("days since 2001-01-01", Some("366_day")).unwrap();
        assert_eq!(d(&t, 59.0), "2001-02-29");
        assert_eq!(d(&t, 366.0), "2002-01-01");
    }

    #[test]
    fn day360() {
        let t = CfTime::parse("days since 2000-01-01", Some("360_day")).unwrap();
        assert_eq!(d(&t, 59.0), "2000-02-30");
        assert_eq!(d(&t, 360.0), "2001-01-01");
        let m = CfTime::parse("months since 2000-01-01", Some("360_day")).unwrap();
        assert_eq!(d(&m, 13.0), "2001-02-01");
    }

    #[test]
    fn calendar_months() {
        let t = CfTime::parse("months since 1960-01-15", Some("standard")).unwrap();
        assert_eq!(d(&t, 1.0), "1960-02-15");
        assert_eq!(d(&t, 25.0), "1962-02-15");
        assert_eq!(d(&t, -1.0), "1959-12-15");
    }

    #[test]
    fn short_epochs_and_negative_values() {
        let t = CfTime::parse("days since 1-1-1", Some("proleptic_gregorian")).unwrap();
        assert_eq!(d(&t, 0.0), "0001-01-01");
        let t = CfTime::parse("days since 2000-01-01", Some("noleap")).unwrap();
        assert_eq!(d(&t, -1.0), "1999-12-31");
    }

    #[test]
    fn encode_roundtrip() {
        for cal in ["standard", "noleap", "360_day", "julian", "all_leap"] {
            let t = CfTime::parse("hours since 1979-01-01", Some(cal)).unwrap();
            for v in [0.0, 1.0, 1234.5, 98765.0, -500.25] {
                let dt = t.decode(v).unwrap();
                assert!((t.encode(&dt) - v).abs() < 1e-6, "{cal} {v}");
            }
        }
    }

    #[test]
    fn rejects_non_time() {
        assert!(CfTime::parse("degrees_north", None).is_none());
        assert!(CfTime::parse("m s-1", None).is_none());
        assert!(CfTime::parse("days since", None).is_none());
    }

    #[test]
    fn resolution() {
        let t = CfTime::parse("days since 2000-01-01", None).unwrap();
        assert_eq!(t.resolution_for_step(1.0), TimeResolution::Day);
        assert_eq!(t.resolution_for_step(30.0), TimeResolution::Month);
        assert_eq!(t.resolution_for_step(365.0), TimeResolution::Year);
        assert_eq!(t.resolution_for_step(0.25), TimeResolution::Minute);
    }
}
