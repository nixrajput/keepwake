use std::ffi::c_char;

use super::cf::{self, CfRef, Owned};
use crate::platform::Battery;

const TYPE: &str = "Type";
const INTERNAL_BATTERY: &str = "InternalBattery";
const IS_PRESENT: &str = "Is Present";
const CURRENT_CAPACITY: &str = "Current Capacity";
const MAX_CAPACITY: &str = "Max Capacity";
const STATE: &str = "Power Source State";
const AC_POWER: &str = "AC Power";

const RETURN_SUCCESS: i32 = 0;
/// `kIOPMThermalLevelCritical`: "thermal conditions may cause imminent shutdown" (IOPM.h). The levels
/// Danger (5) and Warning (100) only slow the system down, as a long build does.
const THERMAL_CRITICAL: u32 = 10;
const THERMAL_UNKNOWN: u32 = 255;

pub(super) const NOTIFY_OK: u32 = 0;
/// `OSThermalPressureLevel` for macOS. A long build reaches Heavy (2), so only the levels above it count.
const PRESSURE_TRAPPING: u64 = 3;
const PRESSURE_SLEEPING: u64 = 4;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: CfRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CfRef;
    fn IOPSCopyPowerSourcesList(info: CfRef) -> CfRef;
    fn IOPSGetPowerSourceDescription(info: CfRef, source: CfRef) -> CfRef;
    fn IOPMGetThermalWarningLevel(level: *mut u32) -> i32;
}

unsafe extern "C" {
    static kOSThermalNotificationPressureLevelName: *const c_char;
    fn notify_register_check(name: *const c_char, token: *mut i32) -> u32;
    fn notify_get_state(token: i32, state: *mut u64) -> u32;
    pub(super) fn notify_cancel(token: i32) -> u32;
}

pub fn battery() -> Option<Battery> {
    // SAFETY: both Copy functions give one reference, and `info` is live for the second call.
    let (info, list) = unsafe {
        let info = Owned::new(IOPSCopyPowerSourcesInfo())?;
        let list = Owned::new(IOPSCopyPowerSourcesList(info.raw()))?;
        (info, list)
    };
    // SAFETY: `list` is a live array, the index is inside it, and `info` outlives each description.
    unsafe {
        (0..CFArrayGetCount(list.raw())).find_map(|i| {
            let source = CFArrayGetValueAtIndex(list.raw(), i);
            let description = IOPSGetPowerSourceDescription(info.raw(), source);
            (!description.is_null())
                .then(|| internal_battery(description))
                .flatten()
        })
    }
}

/// # Safety
/// `source` is a live value.
unsafe fn internal_battery(source: CfRef) -> Option<Battery> {
    // SAFETY: every value comes from `source`, which the caller keeps live.
    unsafe {
        if !cf::is_string(cf::get(source, TYPE)?, INTERNAL_BATTERY)
            || cf::get(source, IS_PRESENT).and_then(|v| cf::as_bool(v)) == Some(false)
        {
            return None;
        }
        Some(Battery {
            percent: percent(
                cf::as_i64(cf::get(source, CURRENT_CAPACITY)?)?,
                cf::as_i64(cf::get(source, MAX_CAPACITY)?)?,
            )?,
            on_ac: cf::is_string(cf::get(source, STATE)?, AC_POWER),
        })
    }
}

fn percent(current: i64, max: i64) -> Option<u8> {
    if max <= 0 {
        return None;
    }
    Some((current.clamp(0, max) as i128 * 100 / max as i128) as u8)
}

pub fn overheating() -> Option<bool> {
    let mut level = THERMAL_UNKNOWN;
    // SAFETY: `level` is a valid out pointer.
    let code = unsafe { IOPMGetThermalWarningLevel(&mut level) };
    either(pressure().and_then(is_trapping), is_critical(code, level))
}

/// `None` sorts below `false`, and `false` below `true`.
fn either(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    a.max(b)
}

fn pressure() -> Option<u64> {
    let (mut token, mut state) = (0, 0);
    // SAFETY: the name is a constant C string of the system, both out pointers are valid, and the token
    // is used only after a successful registration and cancelled once.
    unsafe {
        if notify_register_check(kOSThermalNotificationPressureLevelName, &mut token) != NOTIFY_OK {
            return None;
        }
        let code = notify_get_state(token, &mut state);
        notify_cancel(token);
        (code == NOTIFY_OK).then_some(state)
    }
}

fn is_trapping(level: u64) -> Option<bool> {
    (level <= PRESSURE_SLEEPING).then_some(level >= PRESSURE_TRAPPING)
}

/// `None` also covers `kIOReturnNotFound`: macOS has published no level since it started.
fn is_critical(code: i32, level: u32) -> Option<bool> {
    (code == RETURN_SUCCESS && level != THERMAL_UNKNOWN).then_some(level == THERMAL_CRITICAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_uses_the_maximum_capacity() {
        assert_eq!(percent(100, 100), Some(100));
        assert_eq!(percent(2500, 5000), Some(50));
        assert_eq!(percent(120, 100), Some(100));
        assert_eq!(percent(-1, 100), Some(0));
        assert_eq!(percent(50, 0), None);
    }

    #[test]
    fn only_the_critical_level_is_overheating() {
        const NOT_FOUND: i32 = 0xe000_02f0_u32 as i32;
        assert_eq!(is_critical(RETURN_SUCCESS, 10), Some(true));
        for level in [0, 5, 100, 110] {
            assert_eq!(is_critical(RETURN_SUCCESS, level), Some(false));
        }
        assert_eq!(is_critical(RETURN_SUCCESS, THERMAL_UNKNOWN), None);
        assert_eq!(is_critical(NOT_FOUND, 0), None);
    }

    #[test]
    fn trapping_is_overheating_and_heavy_is_not() {
        for level in 0..=2 {
            assert_eq!(is_trapping(level), Some(false), "{level}");
        }
        for level in 3..=4 {
            assert_eq!(is_trapping(level), Some(true), "{level}");
        }
        for level in [5, 30, u64::MAX] {
            assert_eq!(is_trapping(level), None, "{level}");
        }
    }

    #[test]
    fn either_heat_signal_is_enough() {
        assert_eq!(either(Some(true), None), Some(true));
        assert_eq!(either(Some(false), Some(true)), Some(true));
        assert_eq!(either(None, Some(true)), Some(true));
        assert_eq!(either(Some(false), None), Some(false));
        assert_eq!(either(None, Some(false)), Some(false));
        assert_eq!(either(None, None), None);
    }

    #[test]
    fn the_real_pressure_is_readable_without_root() {
        assert!(pressure().and_then(is_trapping).is_some());
    }

    #[test]
    fn the_real_calls_return_a_value_in_range() {
        if let Some(b) = battery() {
            assert!(b.percent <= 100);
        }
        overheating();
    }
}
