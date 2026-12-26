use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LARGE,
    PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::core::PCWSTR;
use windows_sys::w;

use super::pure::HeatWatch;

/// Microsoft: "The temperature of the thermal zone in degrees Kelvin".
const COUNTER: PCWSTR = w!("\\Thermal Zone Information(*)\\Temperature");
/// From pdh.h. Without it, PDH may cut a value at 100.
const PDH_FMT_NOCAP100: u32 = 0x8000;
/// Less than the interval of the session's checks, so that each of them gets a new reading.
const MIN_INTERVAL: Duration = Duration::from_secs(30);

/// Several checks. An older answer means that a reading hangs, and says nothing about now.
const MAX_AGE: Duration = Duration::from_secs(300);

#[derive(Default)]
struct Heat {
    watch: HeatWatch,
    /// The answer, and when it came.
    answer: Option<(bool, Instant)>,
    last: Option<Instant>,
    reading: bool,
}

impl Heat {
    fn answer_at(&self, now: Instant) -> Option<bool> {
        self.answer
            .filter(|(_, since)| now.duration_since(*since) < MAX_AGE)
            .map(|(hot, _)| hot)
    }
}

static HEAT: Mutex<Option<Heat>> = Mutex::new(None);

/// The answer of the last finished reading. Each call may start the next reading in its own thread,
/// because the counters can be slow, and the session must keep answering.
pub fn overheating() -> Option<bool> {
    let mut heat = HEAT.lock().ok()?;
    let heat = heat.get_or_insert_default();
    if !heat.reading && heat.last.is_none_or(|last| last.elapsed() >= MIN_INTERVAL) {
        heat.last = Some(Instant::now());
        heat.reading = thread::Builder::new().spawn(read_and_judge).is_ok();
    }
    heat.answer_at(Instant::now())
}

fn read_and_judge() {
    let readings = temperatures();
    if let Ok(mut heat) = HEAT.lock() {
        let heat = heat.get_or_insert_default();
        let now = Instant::now();
        heat.answer = heat.watch.check(&readings, now).map(|hot| (hot, now));
        heat.reading = false;
    }
}

struct Query(PDH_HQUERY);

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: PdhOpenQueryW returned this handle, and nothing uses it later.
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// The name and the temperature in kelvin of every thermal zone. Empty if Windows gives none, for
/// example in a session that is not interactive.
fn temperatures() -> Vec<(String, u32)> {
    let mut query = null_mut();
    // SAFETY: null means live data, and `query` is a valid out pointer.
    if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != 0 {
        return Vec::new();
    }
    let query = Query(query);
    let mut counter = null_mut();
    let format = PDH_FMT_LARGE | PDH_FMT_NOCAP100;
    let (mut size, mut count) = (0, 0);
    // SAFETY: the query is open, the path is NUL-terminated, and every out pointer is valid.
    // A size of 0 with a null buffer asks for the size.
    let code = unsafe {
        if PdhAddEnglishCounterW(query.0, COUNTER, 0, &mut counter) != 0
            || PdhCollectQueryData(query.0) != 0
        {
            return Vec::new();
        }
        PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, null_mut())
    };
    if code != PDH_MORE_DATA {
        return Vec::new();
    }
    // The items come first and their names follow in the same buffer, so its type gives the alignment.
    let length = (size as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
    let mut items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); length];
    // SAFETY: `items` has at least `size` bytes.
    if unsafe {
        PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, items.as_mut_ptr())
    } != 0
    {
        return Vec::new();
    }
    items
        .iter()
        .take(count as usize)
        .filter(|item| {
            [PDH_CSTATUS_VALID_DATA, PDH_CSTATUS_NEW_DATA].contains(&item.FmtValue.CStatus)
        })
        .filter_map(|item| {
            // SAFETY: the status is valid, and PDH_FMT_LARGE selects this member.
            let kelvin = unsafe { item.FmtValue.Anonymous.largeValue };
            // SAFETY: the name is NUL-terminated and lies in `items`.
            let name = unsafe { super::security::wide_text(item.szName) };
            Some((name, u32::try_from(kelvin).ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // A virtual machine has no thermal zone, so an empty list is right there.
    #[test]
    fn temperatures_can_be_read() {
        println!("thermal zones: {:?}", temperatures());
    }

    #[test]
    fn an_old_answer_does_not_count() {
        let now = Instant::now();
        let heat = Heat {
            answer: Some((false, now)),
            ..Heat::default()
        };
        assert_eq!(heat.answer_at(now + MAX_AGE / 2), Some(false));
        assert_eq!(heat.answer_at(now + MAX_AGE), None);
    }

    #[test]
    fn the_first_answer_does_not_wait() {
        let start = Instant::now();
        assert_eq!(overheating(), None);
        assert!(start.elapsed() < Duration::from_millis(100));
    }
}
