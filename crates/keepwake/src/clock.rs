use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::duration::show;
use crate::platform;

const MINUTES_PER_DAY: u32 = 24 * 60;
/// Longer than any day with a clock change.
const MAX_SCAN_MINUTES: u64 = 50 * 60;

pub fn now() -> u64 {
    since_epoch().as_secs()
}

pub fn since_epoch() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// The Unix time after this long, in the form that `Waiter::wait` takes.
#[cfg(test)]
pub(crate) fn after(wait: Duration) -> Option<Duration> {
    Some(since_epoch() + wait)
}

/// Parses `18:00`, `6pm` or `6:30pm` into the next Unix time with that local time.
pub fn parse_until(text: &str) -> Result<u64, String> {
    let (hour, minute) = parse_time(text)?;
    platform::next_local(hour, minute)
}

fn parse_time(text: &str) -> Result<(u8, u8), String> {
    let bad = || {
        format!(
            "'{}' is not a valid time. Use a form like 18:00, 6pm or 6:30pm.",
            show(text)
        )
    };
    let number = |s: &str, min_len: usize| -> Option<u8> {
        let ok = (min_len..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        if ok { s.parse().ok() } else { None }
    };
    let (clock, noon_offset) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(rest), _) => (rest, Some(0)),
        (_, Some(rest)) => (rest, Some(12)),
        _ => (text, None),
    };
    let (hour, minute) = match clock.split_once(':') {
        Some((h, m)) => (number(h, 1), number(m, 2)),
        None if noon_offset.is_some() => (number(clock, 1), Some(0)),
        None => return Err(bad()),
    };
    match (hour, minute, noon_offset) {
        (Some(h @ 0..=23), Some(m @ 0..=59), None) => Ok((h, m)),
        (Some(h @ 1..=12), Some(m @ 0..=59), Some(offset)) => Ok((h % 12 + offset, m)),
        _ => Err(bad()),
    }
}

/// Finds the first whole minute after `now` when the local clock reaches `hour:minute`.
/// `local` gives the local minute of the day for a Unix time.
/// If a clock change skips that time, the result is the moment of the change.
pub fn next_match(
    now: u64,
    hour: u8,
    minute: u8,
    local: impl Fn(u64) -> Option<u32>,
) -> Option<u64> {
    let target = u32::from(hour) * 60 + u32::from(minute);
    let ahead = |from: u32, to: u32| (to + MINUTES_PER_DAY - from) % MINUTES_PER_DAY;
    let first = now / 60;
    let mut previous = local(first * 60)?;
    for t in (first + 1..=first + MAX_SCAN_MINUTES).map(|m| m * 60) {
        let current = local(t)?;
        let step = ahead(previous, current);
        let clock_went_back = step > MINUTES_PER_DAY / 2;
        let skipped = !clock_went_back && (1..=step).contains(&ahead(previous, target));
        if current == target || skipped {
            return Some(t);
        }
        previous = current;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    #[test]
    fn reads_valid_times() {
        for (text, want) in [
            ("18:00", (18, 0)),
            ("6:05", (6, 5)),
            ("00:00", (0, 0)),
            ("23:59", (23, 59)),
            ("6pm", (18, 0)),
            ("6:30pm", (18, 30)),
            ("06:30am", (6, 30)),
            ("12am", (0, 0)),
            ("12pm", (12, 0)),
            ("12:01am", (0, 1)),
        ] {
            assert_eq!(parse_time(text), Ok(want), "{text}");
        }
    }

    #[test]
    fn rejects_other_times() {
        for text in [
            "",
            "18",
            "24:00",
            "18:60",
            "18:0",
            "18:000",
            "018:00",
            ":30",
            "18:",
            "0am",
            "13pm",
            "0:30pm",
            "pm",
            "6PM",
            "6 pm",
            "+6:00",
            "-1:00",
            "6:+1",
            "6:30:00",
            "６pm",
            "é",
            "6p",
            "6\u{1b}[2Jpm",
        ] {
            let err = parse_time(text).unwrap_err();
            assert!(!err.contains('\u{1b}'), "{err:?}");
        }
    }

    #[test]
    fn next_match_is_later_today_or_tomorrow() {
        let utc = |t: u64| Some((t % DAY / 60) as u32);
        let six_pm = 100 * DAY + 18 * 3_600;
        assert_eq!(next_match(six_pm - 1, 18, 0, utc), Some(six_pm));
        assert_eq!(next_match(six_pm, 18, 0, utc), Some(six_pm + DAY));
        assert_eq!(next_match(six_pm + 59, 18, 0, utc), Some(six_pm + DAY));
        // 11 PM to 6 AM crosses midnight.
        assert_eq!(
            next_match(100 * DAY + 23 * 3_600, 6, 0, utc),
            Some(101 * DAY + 6 * 3_600)
        );
    }

    #[test]
    fn next_match_handles_clocks_that_change() {
        // The clock jumps from 02:00 to 03:00 at `change`.
        let change = 100 * DAY + 2 * 3_600;
        let spring = |t: u64| Some(((t + if t >= change { 3_600 } else { 0 }) % DAY / 60) as u32);
        // 02:30 does not exist, so the wait ends when the clock passes it.
        assert_eq!(next_match(change - 3_600, 2, 30, spring), Some(change));
        assert_eq!(next_match(change - 3_600, 3, 0, spring), Some(change));
        assert_eq!(
            next_match(change - 3_600, 4, 0, spring),
            Some(change + 3_600)
        );

        // The clock jumps from 02:00 back to 01:00 at `change`.
        let autumn = |t: u64| Some(((t - if t >= change { 3_600 } else { 0 }) % DAY / 60) as u32);
        let first = change - 1_800;
        assert_eq!(next_match(first - 60, 1, 30, autumn), Some(first));
        assert_eq!(next_match(first, 1, 30, autumn), Some(first + 3_600));
        // 25 hours between two matches.
        assert_eq!(
            next_match(change - 7_200, 0, 0, autumn),
            Some(change - 7_200 + 25 * 3_600)
        );
    }
}
