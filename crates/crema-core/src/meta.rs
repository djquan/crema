use std::collections::{BTreeSet, HashMap};
use std::time::SystemTime;

use crate::{AssetId, EditParams, Flag, KeywordPath, Rating};

pub type Metadata = HashMap<AssetId, AssetMeta>;

/// Everything known about an asset beyond its files, parsed from the sidecar, embedded XMP,
/// and EXIF.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetMeta {
    pub rating: Rating,
    pub flag: Flag,
    /// In display order.
    pub keywords: BTreeSet<KeywordPath>,
    pub edits: EditParams,
    pub captured: Option<CaptureTime>,
    pub modified: SystemTime,
    /// The size of the file in bytes.
    pub size: u64,
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
}

/// A capture time as cameras record it in EXIF: the wall clock where the picture was taken,
/// and, when the file says, that clock's offset from UTC (EXIF's OffsetTimeOriginal). Times
/// order by the instant they name; a time without an offset counts its wall clock as UTC, as
/// no zone can be known for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CaptureTime {
    /// Seconds since 1970-01-01 00:00:00 of the same wall clock.
    local: i64,
    offset_minutes: Option<i16>,
}

impl CaptureTime {
    pub fn from_civil(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Option<CaptureTime> {
        let valid = (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day)
            && hour < 24
            && minute < 60
            && second < 60;
        valid.then(|| {
            let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
            CaptureTime {
                local: days * 86_400
                    + i64::from(hour) * 3_600
                    + i64::from(minute) * 60
                    + i64::from(second),
                offset_minutes: None,
            }
        })
    }

    /// This wall clock at `minutes` east of UTC. `None` past ±14 hours, beyond any zone.
    pub fn at_offset(self, minutes: i16) -> Option<CaptureTime> {
        (minutes.unsigned_abs() <= 14 * 60).then_some(CaptureTime {
            offset_minutes: Some(minutes),
            ..self
        })
    }

    pub fn offset_minutes(self) -> Option<i16> {
        self.offset_minutes
    }

    /// Seconds since the Unix epoch of the instant this names, reading the wall clock as UTC
    /// when the offset is unknown.
    pub fn instant(self) -> i64 {
        self.local - 60 * i64::from(self.offset_minutes.unwrap_or(0))
    }

    /// Seconds since 1970-01-01 00:00:00 of the wall clock, ignoring the offset.
    pub fn seconds(self) -> i64 {
        self.local
    }

    /// The wall clock's `(year, month, day, hour, minute, second)`, the inverse of
    /// `from_civil`.
    pub fn civil(self) -> (i32, u8, u8, u8, u8, u8) {
        let (days, secs) = (self.local.div_euclid(86_400), self.local.rem_euclid(86_400));
        let (year, month, day) = civil_from_days(days);
        (
            year as i32,
            month as u8,
            day as u8,
            (secs / 3_600) as u8,
            (secs / 60 % 60) as u8,
            (secs % 60) as u8,
        )
    }
}

impl Ord for CaptureTime {
    fn cmp(&self, other: &CaptureTime) -> std::cmp::Ordering {
        let key = |t: &CaptureTime| (t.instant(), t.local, t.offset_minutes);
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for CaptureTime {
    fn partial_cmp(&self, other: &CaptureTime) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// Howard Hinnant's days_from_civil: proleptic Gregorian date to days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// Howard Hinnant's civil_from_days, the inverse of days_from_civil.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    pub make: String,
    pub model: String,
    pub lens: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExposureInfo {
    pub exposure_time_s: Option<f64>,
    pub f_number: Option<f32>,
    pub iso: Option<u32>,
    pub exposure_bias_ev: Option<f32>,
    pub focal_length_mm: Option<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> Option<i64> {
        CaptureTime::from_civil(y, mo, d, h, mi, s).map(CaptureTime::seconds)
    }

    #[test]
    fn matches_unix_seconds_for_known_instants() {
        assert_eq!(at(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(at(2000, 3, 1, 0, 0, 0), Some(951_868_800));
        assert_eq!(at(2026, 10, 29, 16, 6, 0), Some(1_793_289_960));
        assert_eq!(at(1969, 12, 31, 23, 59, 59), Some(-1));
    }

    #[test]
    fn rejects_impossible_dates_and_times() {
        assert_eq!(at(2025, 2, 29, 0, 0, 0), None);
        assert_eq!(at(1900, 2, 29, 0, 0, 0), None);
        assert_eq!(at(2026, 4, 31, 0, 0, 0), None);
        assert_eq!(at(2026, 0, 1, 0, 0, 0), None);
        assert_eq!(at(2026, 13, 1, 0, 0, 0), None);
        assert_eq!(at(2026, 1, 0, 0, 0, 0), None);
        assert_eq!(at(2026, 1, 32, 0, 0, 0), None);
        assert_eq!(at(2026, 1, 1, 24, 0, 0), None);
        assert_eq!(at(2026, 1, 1, 0, 60, 0), None);
        assert_eq!(at(2026, 1, 1, 0, 0, 60), None);
    }

    #[test]
    fn accepts_leap_days() {
        assert!(at(2024, 2, 29, 0, 0, 0).is_some());
        assert!(at(2000, 2, 29, 0, 0, 0).is_some());
        assert_eq!(
            at(2024, 3, 1, 0, 0, 0).unwrap() - at(2024, 2, 29, 0, 0, 0).unwrap(),
            86_400
        );
    }

    #[test]
    fn civil_inverts_from_civil() {
        for (y, mo, d, h, mi, s) in [
            (1970, 1, 1, 0, 0, 0),
            (1969, 12, 31, 23, 59, 59),
            (2000, 2, 29, 12, 30, 1),
            (2026, 10, 29, 16, 6, 0),
            (1600, 3, 1, 0, 0, 0),
            (2400, 12, 31, 23, 0, 59),
        ] {
            let time = CaptureTime::from_civil(y, mo, d, h, mi, s).unwrap();
            assert_eq!(time.civil(), (y, mo, d, h, mi, s));
        }
        for seconds in (-3_000_000_000i64..3_000_000_000).step_by(7_777_777) {
            let time = CaptureTime {
                local: seconds,
                offset_minutes: None,
            };
            let (y, mo, d, h, mi, s) = time.civil();
            assert_eq!(at(y, mo, d, h, mi, s), Some(seconds));
        }
    }

    #[test]
    fn orders_chronologically() {
        let times = [
            CaptureTime::from_civil(2026, 9, 2, 10, 0, 0),
            CaptureTime::from_civil(2026, 9, 2, 10, 0, 1),
            CaptureTime::from_civil(2026, 9, 3, 0, 0, 0),
            CaptureTime::from_civil(2026, 10, 1, 0, 0, 0),
            CaptureTime::from_civil(2027, 1, 1, 0, 0, 0),
        ];
        assert!(times.windows(2).all(|w| w[0] < w[1]));
    }

    fn zoned(h: u8, mi: u8, offset: i16) -> CaptureTime {
        CaptureTime::from_civil(2026, 10, 4, h, mi, 0)
            .unwrap()
            .at_offset(offset)
            .unwrap()
    }

    #[test]
    fn times_with_offsets_order_by_the_instant_they_name() {
        assert!(
            zoned(16, 35, -420) < zoned(16, 0, -480),
            "an iPhone at 23:35 UTC before a Sony at 00:00 UTC the next day"
        );
        assert!(
            zoned(18, 0, -600) > zoned(19, 30, -480),
            "a GoPro at 04:00 UTC after a Sony at 03:30 UTC"
        );
        assert!(
            zoned(9, 0, 60) < zoned(8, 30, 0),
            "08:00 UTC before 08:30 UTC"
        );
        assert_eq!(zoned(10, 0, -420).instant(), zoned(17, 0, 0).instant());
        assert_eq!(zoned(10, 0, -420).civil(), (2026, 10, 4, 10, 0, 0));
    }

    #[test]
    fn a_time_without_an_offset_orders_as_utc_and_ties_stay_distinct() {
        let unzoned = CaptureTime::from_civil(2026, 10, 4, 10, 0, 0).unwrap();
        assert_eq!(unzoned.offset_minutes(), None);
        assert!(unzoned < zoned(10, 0, -60), "10:00 UTC before 11:00 UTC");
        assert!(unzoned > zoned(10, 30, 60), "10:00 UTC after 09:30 UTC");
        let utc = zoned(10, 0, 0);
        assert_ne!(unzoned, utc);
        assert_ne!(
            unzoned.cmp(&utc),
            std::cmp::Ordering::Equal,
            "Ord agrees with Eq"
        );
    }

    #[test]
    fn offsets_beyond_any_zone_are_refused() {
        let t = CaptureTime::from_civil(2026, 10, 4, 10, 0, 0).unwrap();
        assert!(t.at_offset(14 * 60).is_some());
        assert!(t.at_offset(-14 * 60).is_some());
        assert_eq!(t.at_offset(14 * 60 + 1), None);
        assert_eq!(t.at_offset(i16::MIN), None);
    }
}
