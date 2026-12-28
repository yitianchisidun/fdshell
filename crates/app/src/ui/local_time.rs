//! Display conversion only. Keep wire and archive values in Unix milliseconds.
#[cfg(windows)]
fn at(ms: u64) -> Option<winsafe::SYSTEMTIME> {
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    let utc = winsafe::FileTimeToSystemTime(&ticks.into()).ok()?;
    winsafe::SystemTimeToTzSpecificLocalTime(None, &utc).ok()
}

pub(super) fn format(ms: u64, date: bool, fraction: bool) -> String {
    #[cfg(windows)]
    if let Some(t) = at(ms) {
        let prefix = if date {
            format!("{:04}-{:02}-{:02} ", t.wYear, t.wMonth, t.wDay)
        } else {
            String::new()
        };
        let suffix = if fraction {
            format!(".{:03}", t.wMilliseconds)
        } else {
            String::new()
        };
        return format!(
            "{prefix}{:02}:{:02}:{:02}{suffix}",
            t.wHour, t.wMinute, t.wSecond
        );
    }
    let _ = (ms, date, fraction);
    "—".into()
}

#[cfg(all(windows, test))]
#[test]
fn local_clock_tracks_windows_and_preserves_precision() {
    // GetLocalTime and GetSystemTimeAsFileTime use the same Windows clock.
    // SystemTime::now uses the precise clock and can be one tick ahead at
    // second boundaries, even between two identical GetLocalTime results.
    let before = winsafe::GetLocalTime();
    let ms = u64::from(winsafe::GetSystemTimeAsFileTime()) / 10_000 - 11_644_473_600_000;
    let after = winsafe::GetLocalTime();
    let shown = format(ms, true, false);
    assert!([before, after].iter().any(|t| shown
        == format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )));
    assert!(format(86_399_997, true, true).ends_with(".997"));
    assert_eq!(format(u64::MAX, true, true), "—");
}
