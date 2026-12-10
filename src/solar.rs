// SPDX-License-Identifier: GPL-3.0-or-later
// Offline sunrise/sunset calculation. Coordinates come from a city the user
// picks in the UI; nothing here touches the network or the Windows location
// service.

use crate::win32;

#[derive(Clone, Copy, Debug)]
pub struct City {
    pub name: &'static str,
    pub country: &'static str,
    pub lat: f64,
    pub lon: f64,
}

pub const CITIES: &[City] = &[
    City {
        name: "Abu Dhabi",
        country: "United Arab Emirates",
        lat: 24.4539,
        lon: 54.3773,
    },
    City {
        name: "Amman",
        country: "Jordan",
        lat: 31.9539,
        lon: 35.9106,
    },
    City {
        name: "Amsterdam",
        country: "Netherlands",
        lat: 52.3676,
        lon: 4.9041,
    },
    City {
        name: "Athens",
        country: "Greece",
        lat: 37.9838,
        lon: 23.7275,
    },
    City {
        name: "Auckland",
        country: "New Zealand",
        lat: -36.8485,
        lon: 174.7633,
    },
    City {
        name: "Baghdad",
        country: "Iraq",
        lat: 33.3152,
        lon: 44.3661,
    },
    City {
        name: "Bangkok",
        country: "Thailand",
        lat: 13.7563,
        lon: 100.5018,
    },
    City {
        name: "Beirut",
        country: "Lebanon",
        lat: 33.8938,
        lon: 35.5018,
    },
    City {
        name: "Berlin",
        country: "Germany",
        lat: 52.52,
        lon: 13.405,
    },
    City {
        name: "Buenos Aires",
        country: "Argentina",
        lat: -34.6037,
        lon: -58.3816,
    },
    City {
        name: "Cairo",
        country: "Egypt",
        lat: 30.0444,
        lon: 31.2357,
    },
    City {
        name: "Casablanca",
        country: "Morocco",
        lat: 33.5731,
        lon: -7.5898,
    },
    City {
        name: "Chicago",
        country: "United States",
        lat: 41.8781,
        lon: -87.6298,
    },
    City {
        name: "Copenhagen",
        country: "Denmark",
        lat: 55.6761,
        lon: 12.5683,
    },
    City {
        name: "Delhi",
        country: "India",
        lat: 28.6139,
        lon: 77.209,
    },
    City {
        name: "Doha",
        country: "Qatar",
        lat: 25.2854,
        lon: 51.531,
    },
    City {
        name: "Dubai",
        country: "United Arab Emirates",
        lat: 25.2048,
        lon: 55.2708,
    },
    City {
        name: "Dublin",
        country: "Ireland",
        lat: 53.3498,
        lon: -6.2603,
    },
    City {
        name: "Helsinki",
        country: "Finland",
        lat: 60.1699,
        lon: 24.9384,
    },
    City {
        name: "Hong Kong",
        country: "China",
        lat: 22.3193,
        lon: 114.1694,
    },
    City {
        name: "Istanbul",
        country: "Türkiye",
        lat: 41.0082,
        lon: 28.9784,
    },
    City {
        name: "Jakarta",
        country: "Indonesia",
        lat: -6.2088,
        lon: 106.8456,
    },
    City {
        name: "Jerusalem",
        country: "Israel",
        lat: 31.7683,
        lon: 35.2137,
    },
    City {
        name: "Johannesburg",
        country: "South Africa",
        lat: -26.2041,
        lon: 28.0473,
    },
    City {
        name: "Karachi",
        country: "Pakistan",
        lat: 24.8607,
        lon: 67.0011,
    },
    City {
        name: "Kuala Lumpur",
        country: "Malaysia",
        lat: 3.139,
        lon: 101.6869,
    },
    City {
        name: "Kuwait City",
        country: "Kuwait",
        lat: 29.3759,
        lon: 47.9774,
    },
    City {
        name: "Lagos",
        country: "Nigeria",
        lat: 6.5244,
        lon: 3.3792,
    },
    City {
        name: "Lisbon",
        country: "Portugal",
        lat: 38.7223,
        lon: -9.1393,
    },
    City {
        name: "London",
        country: "United Kingdom",
        lat: 51.5074,
        lon: -0.1278,
    },
    City {
        name: "Los Angeles",
        country: "United States",
        lat: 34.0522,
        lon: -118.2437,
    },
    City {
        name: "Madrid",
        country: "Spain",
        lat: 40.4168,
        lon: -3.7038,
    },
    City {
        name: "Manila",
        country: "Philippines",
        lat: 14.5995,
        lon: 120.9842,
    },
    City {
        name: "Melbourne",
        country: "Australia",
        lat: -37.8136,
        lon: 144.9631,
    },
    City {
        name: "Mexico City",
        country: "Mexico",
        lat: 19.4326,
        lon: -99.1332,
    },
    City {
        name: "Miami",
        country: "United States",
        lat: 25.7617,
        lon: -80.1918,
    },
    City {
        name: "Moscow",
        country: "Russia",
        lat: 55.7558,
        lon: 37.6173,
    },
    City {
        name: "Mumbai",
        country: "India",
        lat: 19.076,
        lon: 72.8777,
    },
    City {
        name: "Nairobi",
        country: "Kenya",
        lat: -1.2921,
        lon: 36.8219,
    },
    City {
        name: "New York",
        country: "United States",
        lat: 40.7128,
        lon: -74.006,
    },
    City {
        name: "Oslo",
        country: "Norway",
        lat: 59.9139,
        lon: 10.7522,
    },
    City {
        name: "Paris",
        country: "France",
        lat: 48.8566,
        lon: 2.3522,
    },
    City {
        name: "Prague",
        country: "Czechia",
        lat: 50.0755,
        lon: 14.4378,
    },
    City {
        name: "Riyadh",
        country: "Saudi Arabia",
        lat: 24.7136,
        lon: 46.6753,
    },
    City {
        name: "Rome",
        country: "Italy",
        lat: 41.9028,
        lon: 12.4964,
    },
    City {
        name: "San Francisco",
        country: "United States",
        lat: 37.7749,
        lon: -122.4194,
    },
    City {
        name: "Sao Paulo",
        country: "Brazil",
        lat: -23.5505,
        lon: -46.6333,
    },
    City {
        name: "Seattle",
        country: "United States",
        lat: 47.6062,
        lon: -122.3321,
    },
    City {
        name: "Seoul",
        country: "South Korea",
        lat: 37.5665,
        lon: 126.978,
    },
    City {
        name: "Shanghai",
        country: "China",
        lat: 31.2304,
        lon: 121.4737,
    },
    City {
        name: "Singapore",
        country: "Singapore",
        lat: 1.3521,
        lon: 103.8198,
    },
    City {
        name: "Stockholm",
        country: "Sweden",
        lat: 59.3293,
        lon: 18.0686,
    },
    City {
        name: "Sydney",
        country: "Australia",
        lat: -33.8688,
        lon: 151.2093,
    },
    City {
        name: "Taipei",
        country: "Taiwan",
        lat: 25.033,
        lon: 121.5654,
    },
    City {
        name: "Tehran",
        country: "Iran",
        lat: 35.6892,
        lon: 51.389,
    },
    City {
        name: "Tokyo",
        country: "Japan",
        lat: 35.6762,
        lon: 139.6503,
    },
    City {
        name: "Toronto",
        country: "Canada",
        lat: 43.6532,
        lon: -79.3832,
    },
    City {
        name: "Vancouver",
        country: "Canada",
        lat: 49.2827,
        lon: -123.1207,
    },
    City {
        name: "Vienna",
        country: "Austria",
        lat: 48.2082,
        lon: 16.3738,
    },
    City {
        name: "Warsaw",
        country: "Poland",
        lat: 52.2297,
        lon: 21.0122,
    },
    City {
        name: "Zurich",
        country: "Switzerland",
        lat: 47.3769,
        lon: 8.5417,
    },
];

/// Returns local (year, month, day, minutes since midnight).
pub fn local_now() -> (i32, u32, u32, u32) {
    let now = win32::local_time();
    (
        now.wYear as i32,
        now.wMonth as u32,
        now.wDay as u32,
        now.wHour as u32 * 60 + now.wMinute as u32,
    )
}

/// Offset from UTC in hours, including daylight saving, without touching the
/// timezone database (the difference between the two clocks is enough).
pub fn local_utc_offset_hours() -> f64 {
    let local = win32::local_time();
    let utc = win32::system_time();
    let local_minutes = local.wHour as i32 * 60 + local.wMinute as i32;
    let utc_minutes = utc.wHour as i32 * 60 + utc.wMinute as i32;
    let mut difference = local_minutes - utc_minutes;
    if difference > 720 {
        difference -= 1440;
    } else if difference < -720 {
        difference += 1440;
    }
    difference as f64 / 60.0
}

pub fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

pub fn day_of_year(year: i32, month: u32, day: u32) -> u32 {
    const CUMULATIVE: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let index = month.clamp(1, 12) as usize - 1;
    CUMULATIVE[index] + day + if month > 2 && is_leap(year) { 1 } else { 0 }
}

pub fn next_date(year: i32, month: u32, day: u32) -> (i32, u32, u32) {
    if day < days_in_month(year, month) {
        (year, month, day + 1)
    } else if month < 12 {
        (year, month + 1, 1)
    } else {
        (year + 1, 1, 1)
    }
}

/// Sunrise and sunset as local minutes since midnight.
///
/// NOAA's approximation is accurate to a couple of minutes at normal
/// latitudes. `None` means the sun does not rise or set that day (polar
/// summer/winter).
pub fn sun_times(
    year: i32,
    month: u32,
    day: u32,
    latitude: f64,
    longitude: f64,
    tz_offset_hours: f64,
) -> Option<(f64, f64)> {
    let doy = day_of_year(year, month, day) as f64;
    let gamma = 2.0 * std::f64::consts::PI / 365.0 * (doy - 1.0);

    let equation_of_time = 229.18
        * (0.000075 + 0.001868 * gamma.cos()
            - 0.032077 * gamma.sin()
            - 0.014615 * (2.0 * gamma).cos()
            - 0.040849 * (2.0 * gamma).sin());

    let declination = 0.006918 - 0.399912 * gamma.cos() + 0.070257 * gamma.sin()
        - 0.006758 * (2.0 * gamma).cos()
        + 0.000907 * (2.0 * gamma).sin()
        - 0.002697 * (3.0 * gamma).cos()
        + 0.00148 * (3.0 * gamma).sin();

    let lat = latitude.to_radians();
    let zenith = 90.833_f64.to_radians();
    let cos_hour_angle =
        zenith.cos() / (lat.cos() * declination.cos()) - lat.tan() * declination.tan();
    if !(-1.0..=1.0).contains(&cos_hour_angle) {
        return None;
    }
    let hour_angle = cos_hour_angle.acos().to_degrees();
    let offset = tz_offset_hours * 60.0;

    let sunrise = wrap_minutes(720.0 - 4.0 * (longitude + hour_angle) - equation_of_time + offset);
    let sunset = wrap_minutes(720.0 - 4.0 * (longitude - hour_angle) - equation_of_time + offset);
    Some((sunrise, sunset))
}

fn wrap_minutes(minutes: f64) -> f64 {
    minutes.rem_euclid(1440.0)
}

pub fn format_clock(minutes: f64) -> String {
    let total = minutes.round().rem_euclid(1440.0) as u32;
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64, tolerance: f64) -> bool {
        (actual - expected).abs() <= tolerance
    }

    #[test]
    fn known_sun_times() {
        // Amman, winter solstice, UTC+3 (Jordan has been on permanent UTC+3).
        let (sr, ss) = sun_times(2024, 12, 21, 31.9539, 35.9106, 3.0).unwrap();
        assert!(close(sr, 7.0 * 60.0 + 33.0, 10.0), "Amman sunrise {sr}");
        assert!(close(ss, 17.0 * 60.0 + 36.0, 10.0), "Amman sunset {ss}");

        // London, summer solstice, UTC+1.
        let (sr, ss) = sun_times(2024, 6, 21, 51.5074, -0.1278, 1.0).unwrap();
        assert!(close(sr, 4.0 * 60.0 + 43.0, 10.0), "London sunrise {sr}");
        assert!(close(ss, 21.0 * 60.0 + 21.0, 10.0), "London sunset {ss}");

        // New York, winter solstice, UTC-5.
        let (sr, ss) = sun_times(2024, 12, 21, 40.7128, -74.006, -5.0).unwrap();
        assert!(close(sr, 7.0 * 60.0 + 16.0, 10.0), "New York sunrise {sr}");
        assert!(close(ss, 16.0 * 60.0 + 32.0, 10.0), "New York sunset {ss}");

        // Sydney, summer solstice, UTC+11.
        let (sr, ss) = sun_times(2024, 12, 21, -33.8688, 151.2093, 11.0).unwrap();
        assert!(close(sr, 5.0 * 60.0 + 41.0, 10.0), "Sydney sunrise {sr}");
        assert!(close(ss, 20.0 * 60.0 + 5.0, 10.0), "Sydney sunset {ss}");
    }

    #[test]
    fn polar_days_and_nights_have_no_times() {
        assert!(sun_times(2024, 6, 21, 78.2232, 15.6469, 2.0).is_none()); // Svalbard summer
        assert!(sun_times(2024, 12, 21, 78.2232, 15.6469, 1.0).is_none()); // Svalbard winter
    }

    #[test]
    fn calendar_helpers() {
        assert_eq!(day_of_year(2024, 1, 1), 1);
        assert_eq!(day_of_year(2024, 12, 31), 366);
        assert_eq!(day_of_year(2023, 12, 31), 365);
        assert_eq!(next_date(2024, 2, 28), (2024, 2, 29));
        assert_eq!(next_date(2024, 2, 29), (2024, 3, 1));
        assert_eq!(next_date(2023, 12, 31), (2024, 1, 1));
    }

    #[test]
    fn century_leap_years_follow_the_gregorian_rule() {
        assert_eq!(day_of_year(2000, 3, 1), 61); // divisible by 400
        assert_eq!(day_of_year(1900, 3, 1), 60); // divisible by 100 only
        assert_eq!(next_date(2000, 2, 28), (2000, 2, 29));
        assert_eq!(next_date(1900, 2, 28), (1900, 3, 1));
    }

    #[test]
    fn bundled_cities_are_valid_and_unique() {
        for city in CITIES {
            assert!(!city.name.is_empty(), "{city:?}");
            assert!(!city.country.is_empty(), "{city:?}");
            assert!((-90.0..=90.0).contains(&city.lat), "{city:?}");
            assert!((-180.0..=180.0).contains(&city.lon), "{city:?}");
        }
        for (index, city) in CITIES.iter().enumerate() {
            let duplicate = CITIES[index + 1..]
                .iter()
                .any(|other| other.name == city.name && other.country == city.country);
            assert!(!duplicate, "duplicate city {city:?}");
        }
    }
}
