//! A moment as this computer's user reads it: in their time zone and format.

/// Whether it was today, the time of day and the date.
pub fn day_and_time(unix: u64) -> Option<(bool, String, String)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let then = imp::local(unix)?;
    let today = imp::same_day(&then, &imp::local(now)?);
    Some((today, imp::time(&then)?, imp::date(&then)?))
}

/// Calendar date in this computer's time zone, as YYYYMMDD.
#[cfg(feature = "browser-viewer")]
pub(crate) fn calendar_day(unix: u64) -> Option<u32> {
    imp::local(unix).map(|at| imp::day(&at))
}

/// The day it is here, as 20261224. 0 if this computer doesn't say.
pub fn today() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|now| imp::local(now.as_secs()))
        .map_or(0, |now| imp::day(&now))
}

#[cfg(windows)]
mod imp {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Globalization::{
        GetDateFormatEx, GetTimeFormatEx, DATE_LONGDATE, TIME_NOSECONDS,
    };
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    /// From 1601, where Windows begins to count, to 1970.
    const EPOCH: u64 = 11_644_473_600;

    pub fn local(unix: u64) -> Option<SYSTEMTIME> {
        let ticks = unix.checked_add(EPOCH)?.checked_mul(10_000_000)?;
        let file = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        // SAFETY: all three outlive the calls.
        unsafe {
            FileTimeToSystemTime(&file, &mut utc).ok()?;
            SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        }
        Some(local)
    }

    pub fn same_day(a: &SYSTEMTIME, b: &SYSTEMTIME) -> bool {
        (a.wYear, a.wMonth, a.wDay) == (b.wYear, b.wMonth, b.wDay)
    }

    pub fn day(at: &SYSTEMTIME) -> u32 {
        u32::from(at.wYear) * 10_000 + u32::from(at.wMonth) * 100 + u32::from(at.wDay)
    }

    pub fn time(at: &SYSTEMTIME) -> Option<String> {
        let mut text = [0u16; 80];
        // SAFETY: the buffer's length goes with it.
        let length = unsafe {
            GetTimeFormatEx(
                PCWSTR::null(),
                TIME_NOSECONDS,
                Some(at),
                PCWSTR::null(),
                Some(&mut text),
            )
        };
        written(&text, length)
    }

    pub fn date(at: &SYSTEMTIME) -> Option<String> {
        let mut text = [0u16; 120];
        // SAFETY: the buffer's length goes with it.
        let length = unsafe {
            GetDateFormatEx(
                PCWSTR::null(),
                DATE_LONGDATE,
                Some(at),
                PCWSTR::null(),
                Some(&mut text),
                PCWSTR::null(),
            )
        };
        written(&text, length)
    }

    /// `length` counts the zero at the end; 0 is a failure.
    fn written(text: &[u16], length: i32) -> Option<String> {
        let length = usize::try_from(length).ok()?.checked_sub(1)?;
        Some(String::from_utf16_lossy(text.get(..length)?))
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn local(unix: u64) -> Option<libc::tm> {
        let seconds = libc::time_t::try_from(unix).ok()?;
        let mut local = std::mem::MaybeUninit::uninit();
        // SAFETY: both outlive the call, and it fills `local` unless it
        // returns null.
        unsafe {
            (!libc::localtime_r(&seconds, local.as_mut_ptr()).is_null())
                .then(|| local.assume_init())
        }
    }

    pub fn same_day(a: &libc::tm, b: &libc::tm) -> bool {
        (a.tm_year, a.tm_yday) == (b.tm_year, b.tm_yday)
    }

    pub fn day(at: &libc::tm) -> u32 {
        let day = (at.tm_year + 1900) * 10_000 + (at.tm_mon + 1) * 100 + at.tm_mday;
        u32::try_from(day).unwrap_or(0)
    }

    pub fn time(at: &libc::tm) -> Option<String> {
        format(at, c"%H:%M")
    }

    pub fn date(at: &libc::tm) -> Option<String> {
        format(at, c"%Y-%m-%d")
    }

    fn format(at: &libc::tm, form: &std::ffi::CStr) -> Option<String> {
        let mut text = [0u8; 64];
        // SAFETY: the buffer's length goes with it.
        let length =
            unsafe { libc::strftime(text.as_mut_ptr().cast(), text.len(), form.as_ptr(), at) };
        (length > 0).then(|| String::from_utf8_lossy(&text[..length]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_is_today_and_long_ago_is_a_date() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (today, time, date) = day_and_time(now).unwrap();
        assert!(today && !time.is_empty() && !date.is_empty());
        let (today, _, date) = day_and_time(1_000_000_000).unwrap();
        assert!(!today && date.contains("2001"), "{date}");
        // The ninth, or still the eighth to the west.
        let day = imp::day(&imp::local(1_000_000_000).unwrap());
        assert!(day == 20010908 || day == 20010909, "{day}");
        assert!(super::today() > 20260000);
    }
}
