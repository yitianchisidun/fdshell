//! Display and edit in the column's clock. Convert only the new instant or
//! the optional local preview, never a server value on its way back to SQL.
use winsafe::SYSTEMTIME;

const TICKS_PER_SECOND: u64 = 10_000_000;

pub(super) struct Clock<'a> {
    at: SYSTEMTIME,
    nanos: u32,
    suffix: &'a str,
    pub(super) utc: bool,
}

// PostgreSQL may return +00, +05:30, or a historical offset with seconds.
// JDBC uses a separating space. Keep the exact suffix, including that space.
fn offset(time: &str) -> Option<(i32, &str)> {
    let (_, tail) = super::clock_parts(time)?;
    let suffix = tail.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let zone = suffix.trim_start();
    if zone == "Z" {
        return Some((0, suffix));
    }
    let unsigned = zone.strip_prefix(['+', '-'])?;
    let digit = |b: u8| b.is_ascii_digit().then_some(i32::from(b) - i32::from(b'0'));
    let pair = |a, b| Some(digit(a)? * 10 + digit(b)?);
    let (h, m, s) = match *unsigned.as_bytes() {
        [a] => (digit(a)?, 0, 0),
        [a, b] => (pair(a, b)?, 0, 0),
        [a, b, c, d] | [a, b, b':', c, d] => (pair(a, b)?, pair(c, d)?, 0),
        [a, b, b':', c, d, b':', e, f] => (pair(a, b)?, pair(c, d)?, pair(e, f)?),
        _ => return None,
    };
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    (h <= 15 && m < 60 && s < 60).then_some((sign * (h * 3600 + m * 60 + s), suffix))
}

impl<'a> Clock<'a> {
    pub(super) fn at(ticks: u64, ty: &str, time: &'a str, utc: bool) -> Option<Self> {
        let zoned = matches!(super::base_type(ty).as_ref(), "timetz" | "timestamptz");
        let (seconds, suffix) = if zoned {
            offset(time).unwrap_or_else(|| {
                let pg = utc || !ty.trim().contains(' ');
                (0, if pg { "+00" } else { " +00:00" })
            })
        } else {
            (0, "")
        };
        let instant = ticks.checked_add_signed(i64::from(seconds) * TICKS_PER_SECOND as i64)?;
        let mut at = winsafe::FileTimeToSystemTime(&instant.into()).ok()?;
        if !zoned && !utc {
            at = winsafe::SystemTimeToTzSpecificLocalTime(None, &at).ok()?;
        }
        Some(Self {
            at,
            nanos: ((ticks % TICKS_PER_SECOND) * 100) as u32,
            suffix,
            utc: (zoned || utc) && seconds == 0,
        })
    }

    pub(super) fn zoned(&self) -> bool {
        self.utc || !self.suffix.is_empty()
    }

    pub(super) fn day(&self) -> String {
        day(&self.at)
    }

    pub(super) fn midnight(&self, scale: usize) -> String {
        self.time(&SYSTEMTIME::default(), 0, scale)
    }

    fn time(&self, t: &SYSTEMTIME, nanos: u32, scale: usize) -> String {
        let mut result = hms(t);
        if scale > 0 {
            result.push('.');
            result.push_str(&format!("{nanos:09}")[..scale.min(9)]);
        }
        result.push_str(self.suffix);
        result
    }

    pub(super) fn value(&self, kind: &str, scale: usize) -> String {
        match kind {
            "date" => self.day(),
            "time" | "timetz" => self.time(&self.at, self.nanos, scale),
            _ => format!("{} {}", self.day(), self.time(&self.at, self.nanos, scale)),
        }
    }
}

fn day(t: &SYSTEMTIME) -> String {
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}
fn hms(t: &SYSTEMTIME) -> String {
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

// Use the selected date's DST rules, not the system's offset today.
pub(super) fn local_equivalent(date: &str, time: &str) -> Option<String> {
    let ([hour, minute, second], tail) = super::clock_parts(time)?;
    let t = SYSTEMTIME {
        wYear: date.get(..4)?.parse().ok()?,
        wMonth: date.get(5..7)?.parse().ok()?,
        wDay: date.get(8..10)?.parse().ok()?,
        wHour: hour.into(),
        wMinute: minute.into(),
        wSecond: second.into(),
        ..Default::default()
    };
    let local = winsafe::SystemTimeToTzSpecificLocalTime(None, &t).ok()?;
    let fraction = tail.split(['+', '-', 'Z', ' ']).next()?;
    Some(format!("{} {}{fraction}", day(&local), hms(&local)))
}

#[cfg(test)]
mod tests;
