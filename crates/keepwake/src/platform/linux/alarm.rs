use std::ffi::{c_int, c_long};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::time::Duration;

const CLOCK_REALTIME: c_int = 0;
/// `CLOCK_MONOTONIC` stands still while the computer sleeps. This one does not.
const CLOCK_BOOTTIME: c_int = 7;
const TFD_CLOEXEC: c_int = 0o2000000;
const TFD_TIMER_ABSTIME: c_int = 1;
const TFD_TIMER_CANCEL_ON_SET: c_int = 2;
const ECANCELED: i32 = 125;

#[repr(C)]
struct Timespec {
    seconds: c_long,
    nanoseconds: c_long,
}

#[repr(C)]
struct Itimerspec {
    interval: Timespec,
    value: Timespec,
}

unsafe extern "C" {
    fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    fn timerfd_create(clock: c_int, flags: c_int) -> c_int;
    fn timerfd_settime(
        fd: c_int,
        flags: c_int,
        new: *const Itimerspec,
        old: *mut Itimerspec,
    ) -> c_int;
}

pub fn steady_time() -> Duration {
    let mut time = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    // SAFETY: `time` is a valid out pointer. The call cannot fail with a clock that the kernel has.
    unsafe { clock_gettime(CLOCK_BOOTTIME, &mut time) };
    Duration::new(time.seconds as u64, time.nanoseconds as u32)
}

/// A wall-clock timer. Its descriptor is readable from the set time on, or after a clock change.
pub(super) struct Alarm {
    fd: OwnedFd,
    /// A test cannot set the clock, so it sets this. The next `set` then answers as after a clock change.
    #[cfg(test)]
    pub(super) clock_was_set: std::cell::Cell<bool>,
}

impl Alarm {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: the call takes two integers and returns a new descriptor or -1.
        let fd = unsafe { timerfd_create(CLOCK_REALTIME, TFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self {
            fd,
            #[cfg(test)]
            clock_was_set: Default::default(),
        })
    }

    pub(super) fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Replaces the last time, so nobody has to read the descriptor. `None` turns the timer off.
    /// Returns false if the clock was set since the last call, because the time can then be wrong.
    pub(super) fn set(&self, until: Option<Duration>) -> io::Result<bool> {
        // Zero turns the timer off.
        let time = until.unwrap_or_default();
        let new = Itimerspec {
            interval: Timespec {
                seconds: 0,
                nanoseconds: 0,
            },
            value: Timespec {
                seconds: time.as_secs() as c_long,
                nanoseconds: time.subsec_nanos() as c_long,
            },
        };
        let flags = match until {
            Some(_) => TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET,
            None => 0,
        };
        // SAFETY: `new` is valid for the call, and null means that the old value is not wanted.
        if unsafe { timerfd_settime(self.fd(), flags, &new, ptr::null_mut()) } == 0 {
            #[cfg(test)]
            if self.clock_was_set.take() {
                return Ok(false);
            }
            return Ok(true);
        }
        match io::Error::last_os_error() {
            // The timer is set in spite of this error.
            e if e.raw_os_error() == Some(ECANCELED) => Ok(false),
            e => Err(e),
        }
    }
}
