use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_LOCK_VIOLATION, FILETIME, SYSTEMTIME,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, PowerCreateRequest, PowerRequestDisplayRequired,
    PowerRequestSystemRequired, PowerSetRequest, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, GetDynamicTimeZoneInformation,
    SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx, TIME_ZONE_ID_INVALID,
};

use super::{Battery, Event, ProcessTarget};
use crate::clock;

mod console;
mod heat;
mod lid;
mod marker;
mod pipe;
mod process;
mod pure;
mod security;
pub use console::catch_end_signals;
pub use heat::overheating;
pub use lid::{LidBlock, lid_changed, lid_left_changed, restore_lid, run_lid_guard};
pub use pipe::{Conn, Waiter, request};
pub use process::{Child, ProcessWatch, spawn_detached};
pub use security::state_dir;
use security::{check, own, wide};

const LOCK_FILE: &str = "lock";
/// The longest PID has 10 digits, and a line end follows.
const MAX_PID_TEXT: u64 = 11;
const REASON: &str = "keepwake: keeping the computer awake";

/// GetSystemPowerStatus: "No system battery" and "Unknown status" (255) both have this bit.
const NO_BATTERY: u8 = 128;
const BATTERY_FULL: u8 = 100;
const AC_ONLINE: u8 = 1;

const TICKS_PER_SECOND: u64 = 10_000_000;

/// Keeps the system awake until it is dropped. Windows also ends it when the process dies.
pub struct SleepBlock {
    _request: OwnedHandle,
}

impl SleepBlock {
    pub fn take(display: bool) -> Result<Self, String> {
        let refused =
            |e: io::Error| format!("Windows refused the request to stay awake: {e}. Try again.");
        let mut reason = wide(REASON);
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: `context` and its text outlive the call, which returns a new handle or -1.
        let request = unsafe { own(PowerCreateRequest(&context)) }.map_err(refused)?;
        // The display request alone does not stop sleep.
        let kinds = [PowerRequestSystemRequired, PowerRequestDisplayRequired];
        for &kind in &kinds[..if display { 2 } else { 1 }] {
            // SAFETY: the request handle is open.
            check(unsafe { PowerSetRequest(request.as_raw_handle(), kind) }).map_err(refused)?;
        }
        Ok(Self { _request: request })
    }
}

/// The single-session lock. The OS frees it when the process dies.
pub struct Lock {
    _file: File,
}

pub fn lock(dir: &Path) -> io::Result<Option<Lock>> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.join(LOCK_FILE))?;
    if !try_lock(&file)? {
        return Ok(None);
    }
    // The number of an old session must never count for this one.
    file.set_len(0)?;
    // Only messages use the new number, so a failure here does not matter.
    let _ = writeln!(file, "{}", std::process::id());
    Ok(Some(Lock { _file: file }))
}

/// The lock file if a session holds the lock, or `None` if the lock is free.
fn held_lock(dir: &Path) -> io::Result<Option<File>> {
    let file = match File::open(dir.join(LOCK_FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    Ok((!try_lock(&file)?).then_some(file))
}

pub fn lock_is_free(dir: &Path) -> io::Result<bool> {
    held_lock(dir).map(|file| file.is_none())
}

/// The PID of the process that holds the session lock. `None` if the lock is free or the PID is not
/// readable.
pub fn lock_holder(dir: &Path) -> Option<u32> {
    let file = held_lock(dir).ok()??;
    let mut text = String::new();
    (&file).take(MAX_PID_TEXT).read_to_string(&mut text).ok()?;
    text.strip_suffix('\n')?.parse().ok()
}

/// Locks one byte far behind the PID, because nobody else can read a locked part of a file.
fn try_lock(file: &File) -> io::Result<bool> {
    let mut place = OVERLAPPED::default();
    place.Anonymous.Anonymous.OffsetHigh = 1;
    // SAFETY: the handle is open and synchronous, so Windows does not use `place` after the call.
    let result = check(unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut place,
        )
    });
    match result {
        Ok(()) => Ok(true),
        Err(e) => match e.raw_os_error().map(|code| code as u32) {
            Some(ERROR_LOCK_VIOLATION | ERROR_IO_PENDING) => Ok(false),
            _ => Err(e),
        },
    }
}

pub fn battery() -> Option<Battery> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid out pointer.
    check(unsafe { GetSystemPowerStatus(&mut status) }).ok()?;
    if status.BatteryFlag & NO_BATTERY != 0 || status.BatteryLifePercent > BATTERY_FULL {
        return None;
    }
    // An unknown power source counts as battery power, so that the battery limit still works.
    Some(Battery {
        percent: status.BatteryLifePercent,
        on_ac: status.ACLineStatus == AC_ONLINE,
    })
}

/// `Instant` reads QueryPerformanceCounter, which also counts the time that the computer sleeps.
pub fn steady_time() -> Duration {
    static FIRST: LazyLock<Instant> = LazyLock::new(Instant::now);
    FIRST.elapsed()
}

/// UTC and local time. `None` = the time is out of the range of Windows.
fn times(epoch: u64) -> Option<(SYSTEMTIME, SYSTEMTIME)> {
    let ticks = epoch
        .checked_mul(TICKS_PER_SECOND)?
        .checked_add(pure::EPOCH_TICKS)?;
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: every pointer is valid.
    unsafe {
        check(FileTimeToSystemTime(&time, &mut utc)).ok()?;
        if GetDynamicTimeZoneInformation(&mut zone) == TIME_ZONE_ID_INVALID {
            return None;
        }
        check(SystemTimeToTzSpecificLocalTimeEx(&zone, &utc, &mut local)).ok()?;
    }
    Some((utc, local))
}

fn seconds(time: &SYSTEMTIME) -> Option<i64> {
    let mut file_time = FILETIME::default();
    // SAFETY: both pointers are valid.
    check(unsafe { SystemTimeToFileTime(time, &mut file_time) }).ok()?;
    Some((process::ticks(file_time) / TICKS_PER_SECOND) as i64)
}

/// Formats a Unix time in the local time zone, for example "2026-12-14 3:20:00 AM UTC+05:30".
/// Windows has no short zone names, only long ones in the language of the system.
pub fn local_time(epoch: u64) -> String {
    let format = || {
        let (utc, t) = times(epoch)?;
        let offset = (seconds(&t)? - seconds(&utc)?) / 60;
        Some(format!(
            "{}-{:02}-{:02} {}:{:02}:{:02} {} UTC{}{:02}:{:02}",
            t.wYear,
            t.wMonth,
            t.wDay,
            (t.wHour + 11) % 12 + 1,
            t.wMinute,
            t.wSecond,
            if t.wHour < 12 { "AM" } else { "PM" },
            if offset < 0 { '-' } else { '+' },
            offset.abs() / 60,
            offset.abs() % 60,
        ))
    };
    format().unwrap_or_else(|| format!("@{epoch}"))
}

pub fn next_local(hour: u8, minute: u8) -> Result<u64, String> {
    clock::next_match(clock::now(), hour, minute, |epoch| {
        times(epoch).map(|(_, local)| u32::from(local.wHour) * 60 + u32::from(local.wMinute))
    })
    .ok_or_else(|| {
        "Windows could not work out the local time. Check the date and time settings.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_has_one_holder() {
        let dir = std::env::temp_dir().join(format!("keepwake-日本-{}-lock", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(LOCK_FILE);
        assert!(lock_is_free(&dir).unwrap() && !file.exists());
        std::fs::write(&file, "123456789\n").unwrap();
        assert!(lock_is_free(&dir).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "123456789\n");
        let first = lock(&dir).unwrap();
        assert!(first.is_some() && !lock_is_free(&dir).unwrap());
        assert!(lock(&dir).unwrap().is_none());
        assert_eq!(lock_holder(&dir), Some(std::process::id()));
        drop(first);
        assert_eq!(lock_holder(&dir), None);
        assert!(lock(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sleep_block_can_be_taken() {
        SleepBlock::take(false).unwrap();
        SleepBlock::take(true).unwrap();
    }

    #[test]
    fn battery_is_in_range() {
        assert!(battery().is_none_or(|b| b.percent <= BATTERY_FULL));
        println!("battery: {:?}", battery());
    }

    #[test]
    fn local_times_agree() {
        for (hour, minute, text) in [
            (0, 0, " 12:00:00 AM "),
            (12, 5, " 12:05:00 PM "),
            (23, 59, " 11:59:00 PM "),
        ] {
            let time = next_local(hour, minute).unwrap();
            assert!(time > clock::now());
            assert!(local_time(time).contains(text), "{}", local_time(time));
        }
        assert_eq!(local_time(u64::MAX), format!("@{}", u64::MAX));
    }
}
