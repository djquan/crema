use std::collections::HashMap;
use std::time::SystemTime;

use crate::{AssetId, EditParams, Flag, Rating};

pub type Metadata = HashMap<AssetId, AssetMeta>;

/// Everything known about an asset beyond its files, parsed from the sidecar, embedded XMP,
/// and EXIF.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetMeta {
    pub rating: Rating,
    pub flag: Flag,
    pub edits: EditParams,
    pub captured: Option<CaptureTime>,
    pub modified: SystemTime,
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
}

/// A wall-clock capture time as cameras record it in EXIF, with no time zone. Stored as
/// seconds since 1970-01-01 00:00:00 of that same unzoned clock, so it orders correctly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaptureTime(i64);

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
            CaptureTime(
                days * 86_400
                    + i64::from(hour) * 3_600
                    + i64::from(minute) * 60
                    + i64::from(second),
            )
        })
    }

    pub fn seconds(self) -> i64 {
        self.0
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
}
