use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BATTERY_CACHE_TTL: Duration = Duration::from_secs(5);

#[cfg(target_os = "vita")]
fn vita_local_datetime() -> Option<vitasdk_sys::SceDateTime> {
    unsafe extern "C" {
        fn sceRtcGetCurrentClockLocalTime(time: *mut vitasdk_sys::SceDateTime) -> core::ffi::c_int;
    }
    unsafe {
        let mut dt: vitasdk_sys::SceDateTime = core::mem::zeroed();
        if sceRtcGetCurrentClockLocalTime(&mut dt) < 0 {
            return None;
        }
        Some(dt)
    }
}

pub fn log_stamp() -> String {
    #[cfg(target_os = "vita")]
    if let Some(dt) = vita_local_datetime() {
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
        );
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let t = secs % 86_400;
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

pub fn clock_hhmm() -> String {
    #[cfg(target_os = "vita")]
    if let Some(dt) = vita_local_datetime() {
        return format!("{:02}:{:02}", dt.hour, dt.minute);
    }
    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return String::from("--:--");
    };
    let mins = (elapsed.as_secs() / 60) % (24 * 60);
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

/// 0 = Sunday (Sakamoto's method).
fn weekday(year: u16, month: u16, day: u16) -> usize {
    const SHIFT: [u16; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = year - u16::from(month < 3);
    usize::from((y + y / 4 - y / 100 + y / 400 + SHIFT[usize::from(month - 1) % 12] + day) % 7)
}

/// Local date as (weekday with 0 = Sunday, day of month, month 1..=12); the console only.
pub fn local_date() -> Option<(usize, u16, u16)> {
    #[cfg(target_os = "vita")]
    {
        let dt = vita_local_datetime()?;
        if !(1..=12).contains(&dt.month) {
            return None;
        }
        Some((weekday(dt.year, dt.month, dt.day), dt.day, dt.month))
    }
    #[cfg(not(target_os = "vita"))]
    None
}

struct BatteryCache {
    at: Instant,
    percent: Option<u8>,
    charging: bool,
}
static BATTERY_CACHE: Mutex<Option<BatteryCache>> = Mutex::new(None);

fn battery_snapshot() -> (Option<u8>, bool) {
    if let Ok(guard) = BATTERY_CACHE.lock() {
        if let Some(cache) = guard.as_ref() {
            if cache.at.elapsed() < BATTERY_CACHE_TTL {
                return (cache.percent, cache.charging);
            }
        }
    }
    let percent = battery_percent_uncached();
    let charging = battery_charging_uncached();
    if let Ok(mut guard) = BATTERY_CACHE.lock() {
        *guard = Some(BatteryCache {
            at: Instant::now(),
            percent,
            charging,
        });
    }
    (percent, charging)
}

pub fn battery_percent() -> Option<u8> {
    battery_snapshot().0
}

pub fn battery_charging() -> bool {
    battery_snapshot().1
}

fn battery_charging_uncached() -> bool {
    #[cfg(target_os = "vita")]
    unsafe {
        vitasdk_sys::scePowerIsBatteryCharging() == 1
    }
    #[cfg(not(target_os = "vita"))]
    false
}

#[cfg(target_os = "vita")]
fn battery_percent_uncached() -> Option<u8> {
    let pct = unsafe { vitasdk_sys::scePowerGetBatteryLifePercent() };
    if pct < 0 {
        return None;
    }
    Some((pct as u8).min(100))
}

#[cfg(not(target_os = "vita"))]
fn battery_percent_uncached() -> Option<u8> {
    None
}

struct StorageCache {
    value: Option<(u64, u64)>,
}
static STORAGE_CACHE: Mutex<Option<StorageCache>> = Mutex::new(None);

/// Cached until the next installed scan (boot, back from LiveArea, after an install): Home and the footer read it every frame, and a fresh
/// sceAppMgrGetDevInfo on the UI thread stalled the frame when coming back to Home.
pub fn storage(dev: &str) -> Option<(u64, u64)> {
    if let Ok(guard) = STORAGE_CACHE.lock()
        && let Some(cache) = guard.as_ref()
    {
        return cache.value;
    }
    storage_fresh(dev)
}

/// Queries now and updates the cache: from the scan thread and free-space checks, never a frame.
pub fn storage_fresh(dev: &str) -> Option<(u64, u64)> {
    let value = storage_uncached(dev);
    if let Ok(mut guard) = STORAGE_CACHE.lock() {
        *guard = Some(StorageCache { value });
    }
    value
}

#[cfg(target_os = "vita")]
fn storage_uncached(dev: &str) -> Option<(u64, u64)> {
    use std::ffi::CString;
    let dev = CString::new(dev).ok()?;
    let mut max_size: u64 = 0;
    let mut free_size: u64 = 0;
    let ret =
        unsafe { vitasdk_sys::sceAppMgrGetDevInfo(dev.as_ptr(), &mut max_size, &mut free_size) };
    if ret < 0 || max_size == 0 {
        return None;
    }
    Some((max_size.saturating_sub(free_size), max_size))
}
#[cfg(not(target_os = "vita"))]
fn storage_uncached(_dev: &str) -> Option<(u64, u64)> {
    None
}

/// "heap 41/192M · cdram 70M free" for the perf overlay and log. Heap is newlib's
/// mallinfo (the Rust allocator sits on it); cdram is what vitaGL can still take.
pub fn memory_summary() -> String {
    #[cfg(target_os = "vita")]
    {
        #[repr(C)]
        struct MallInfo { arena: usize, ordblks: usize, smblks: usize, hblks: usize, hblkhd: usize, usmblks: usize, fsmblks: usize, uordblks: usize, fordblks: usize, keepcost: usize }
        unsafe extern "C" { fn mallinfo() -> MallInfo; }
        let heap = unsafe { mallinfo() };
        let mut free = vitasdk_sys::SceKernelFreeMemorySizeInfo { size: std::mem::size_of::<vitasdk_sys::SceKernelFreeMemorySizeInfo>() as i32, size_user: 0, size_cdram: 0, size_phycont: 0 };
        unsafe { vitasdk_sys::sceKernelGetFreeMemorySize(&mut free) };
        const M: usize = 1024 * 1024;
        format!("heap {}/{}M · cdram {}M free", heap.uordblks / M, heap.arena / M, free.size_cdram as usize / M)
    }
    #[cfg(not(target_os = "vita"))]
    String::new()
}
#[cfg(test)]
mod tests {
    #[test]
    fn weekdays_match_the_calendar() {
        assert_eq!(super::weekday(2025, 11, 28), 5);
        assert_eq!(super::weekday(2026, 12, 1), 2);
        assert_eq!(super::weekday(2024, 2, 29), 4);
        assert_eq!(super::weekday(2023, 1, 1), 0);
    }
    #[test]
    fn log_stamp_is_a_full_date() {
        let stamp = super::log_stamp();
        assert_eq!(stamp.len(), 19, "{stamp}");
        assert!(stamp.starts_with("20"), "{stamp}");
    }
}
