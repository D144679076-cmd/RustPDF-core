//! Calendar arithmetic for the `localtime_r` shim (pure, host-testable).

/// Broken-down time, field order matching wasi-libc's `struct tm`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tm {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
    pub tm_gmtoff: i32,
    pub tm_zone: *const core::ffi::c_char,
    pub tm_nsec: i32,
}

/// Days since 1970-01-01 to (year, month 1-12, day 1-31), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, i32, i32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as i32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as i32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Breaks `epoch_secs + offset_secs` into calendar fields.
///
/// `offset_secs` is the local offset east of UTC; it is recorded in `tm_gmtoff`.
pub(crate) fn breakdown(epoch_secs: i64, offset_secs: i32) -> Tm {
    let local = epoch_secs.saturating_add(offset_secs as i64);
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    const CUM: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let mut yday = CUM[(m - 1) as usize] + d - 1;
    if m > 2 && is_leap(y) {
        yday += 1;
    }
    Tm {
        tm_sec: (rem % 60) as i32,
        tm_min: ((rem / 60) % 60) as i32,
        tm_hour: (rem / 3600) as i32,
        tm_mday: d,
        tm_mon: m - 1,
        tm_year: (y - 1900) as i32,
        tm_wday: (days + 4).rem_euclid(7) as i32,
        tm_yday: yday,
        tm_isdst: 0,
        tm_gmtoff: offset_secs,
        tm_zone: core::ptr::null(),
        tm_nsec: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_thursday_jan_1_1970() {
        let t = breakdown(0, 0);
        assert_eq!(
            (t.tm_year, t.tm_mon, t.tm_mday, t.tm_wday, t.tm_yday),
            (70, 0, 1, 4, 0)
        );
    }

    #[test]
    fn leap_day_2024() {
        // 2024-02-29 12:34:56 UTC
        let t = breakdown(1_709_210_096, 0);
        assert_eq!((t.tm_year, t.tm_mon, t.tm_mday), (124, 1, 29));
        assert_eq!((t.tm_hour, t.tm_min, t.tm_sec), (12, 34, 56));
        assert_eq!(t.tm_yday, 59);
        assert_eq!(t.tm_wday, 4);
    }

    #[test]
    fn offset_crosses_day_and_pre_epoch() {
        let t = breakdown(0, -3600); // 1969-12-31 23:00
        assert_eq!(
            (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour),
            (69, 11, 31, 23)
        );
        assert_eq!(t.tm_yday, 364);
        assert_eq!(t.tm_gmtoff, -3600);
    }

    #[test]
    fn year_2000_leap_century() {
        // 2000-03-01 00:00:00 UTC
        let t = breakdown(951_868_800, 0);
        assert_eq!((t.tm_year, t.tm_mon, t.tm_mday, t.tm_yday), (100, 2, 1, 60));
    }
}
