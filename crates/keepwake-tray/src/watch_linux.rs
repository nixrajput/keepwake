//! Waits for a change with `inotify`: a session's socket and lock, its report and the settings.

use std::ffi::{CString, c_char, c_int, c_long, c_short, c_ulong};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use crate::watch::{Watched, nearest};

const CLOEXEC: c_int = 0o2_000_000;
/// Written, closed after writing (a killed process too), renamed, created or deleted. The last two
/// are for the folder itself.
const CHANGES: u32 = 0x2 | 0x8 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800;

const POLLIN: c_short = 1;
const CLOCK_REALTIME: c_int = 0;
const ABSOLUTE_TIME: c_int = 1;
const CANCEL_ON_SET: c_int = 2;

/// `struct pollfd`.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

/// `struct itimerspec`: seconds and nanoseconds, twice.
#[repr(C)]
struct TimerSpec {
    interval: [c_long; 2],
    value: [c_long; 2],
}

unsafe extern "C" {
    fn inotify_init1(flags: c_int) -> c_int;
    fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
    fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
    fn timerfd_create(clock: c_int, flags: c_int) -> c_int;
    fn timerfd_settime(
        fd: c_int,
        flags: c_int,
        new: *const TimerSpec,
        old: *mut TimerSpec,
    ) -> c_int;
}

pub fn wait(watched: &Watched, ready: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    // SAFETY: inotify_init1 takes only flags, and `own` checks the result.
    let changes = own(unsafe { inotify_init1(CLOEXEC) })?;
    for path in &watched.paths {
        nearest(path, |path| add(&changes, path))?;
    }
    let resume = resume()?;
    ready()?;
    let mut any = [&changes, &resume].map(|file| PollFd {
        fd: file.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    });
    // SAFETY: the array lives during the call, and its length is right.
    check(unsafe { poll(any.as_mut_ptr(), any.len() as c_ulong, -1) }).map(drop)
}

fn check(result: c_int) -> io::Result<c_int> {
    match result {
        0.. => Ok(result),
        _ => Err(io::Error::last_os_error()),
    }
}

fn own(fd: c_int) -> io::Result<File> {
    // SAFETY: the callers pass a new descriptor that nothing else owns.
    check(fd).map(|fd| unsafe { File::from_raw_fd(fd) })
}

fn add(changes: &File, path: &Path) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: the path ends with NUL and the descriptor is open.
    check(unsafe { inotify_add_watch(changes.as_raw_fd(), path.as_ptr(), CHANGES) }).map(drop)
}

/// A timer that never ends. The kernel cancels it when the computer wakes up or someone sets the clock,
/// and that makes it readable.
fn resume() -> io::Result<File> {
    // SAFETY: timerfd_create takes only a clock and flags, and `own` checks the result.
    let timer = own(unsafe { timerfd_create(CLOCK_REALTIME, CLOEXEC) })?;
    let never = TimerSpec {
        interval: [0; 2],
        value: [c_long::MAX, 0],
    };
    let flags = ABSOLUTE_TIME | CANCEL_ON_SET;
    // SAFETY: the descriptor is open, the time is valid, and the old value may be null.
    check(unsafe { timerfd_settime(timer.as_raw_fd(), flags, &never, ptr::null_mut()) })?;
    Ok(timer)
}
