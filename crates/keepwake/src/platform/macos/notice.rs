use std::ffi::{CStr, c_char, c_int};
use std::fs::File;
use std::io::{self, Read};
use std::mem::ManuallyDrop;
use std::os::fd::{FromRawFd, RawFd};

use super::power_source::{NOTIFY_OK, notify_cancel};

/// `kNotifyClockSet` in notify_keys.h: "Sent when a process modifies the system clock".
pub(super) const CLOCK_SET: &CStr = c"com.apple.system.clock_set";

unsafe extern "C" {
    fn notify_register_file_descriptor(
        name: *const c_char,
        fd: *mut c_int,
        flags: c_int,
        token: *mut c_int,
    ) -> u32;
}

/// A system notice as a descriptor. macOS writes one number to it for each notice.
pub(super) struct Notice {
    pub(super) fd: RawFd,
    token: c_int,
}

impl Notice {
    pub(super) fn new(name: &CStr) -> io::Result<Self> {
        let (mut fd, mut token) = (-1, 0);
        // SAFETY: the name ends with a NUL byte, and both out pointers are valid.
        let code =
            unsafe { notify_register_file_descriptor(name.as_ptr(), &mut fd, 0, &mut token) };
        if code != NOTIFY_OK {
            return Err(io::Error::other(format!(
                "macOS does not report changes of the clock (code {code})"
            )));
        }
        Ok(Self { fd, token })
    }

    /// Call this only when the descriptor is readable. Otherwise it blocks.
    pub(super) fn take(&self) -> io::Result<()> {
        // SAFETY: the descriptor is open until drop, and ManuallyDrop never closes it.
        let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(self.fd) });
        file.read_exact(&mut [0; size_of::<c_int>()])
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        // SAFETY: the token is valid and cancelled once. libnotify owns the descriptor and closes it.
        unsafe { notify_cancel(self.token) };
    }
}
