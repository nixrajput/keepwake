//! Waits for a change with `kqueue`: the entries of the folders, an edit of the settings file, and the
//! end of the session's process.

use std::ffi::{c_int, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::ptr;

use crate::watch::{Watched, nearest};

/// Open only for events: it does not keep a volume from being ejected.
const EVENTS_ONLY: c_int = 0x8000;
const VNODE: i16 = -4;
const PROCESS: i16 = -5;
const ADD: u16 = 0x1;
const CLEAR: u16 = 0x20;
/// Deleted, written, extended or renamed.
const CHANGES: u32 = 0x1 | 0x2 | 0x4 | 0x20;
const EXIT: u32 = 0x8000_0000;

/// `struct kevent`.
#[repr(C)]
struct Event {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut c_void,
}

impl Event {
    fn new(ident: usize, filter: i16, fflags: u32) -> Self {
        Self {
            ident,
            filter,
            flags: ADD | CLEAR,
            fflags,
            data: 0,
            udata: ptr::null_mut(),
        }
    }
}

unsafe extern "C" {
    fn kqueue() -> c_int;
    fn kevent(
        queue: c_int,
        changes: *const Event,
        change_count: c_int,
        events: *mut Event,
        event_count: c_int,
        timeout: *const c_void,
    ) -> c_int;
}

pub fn wait(watched: &Watched, ready: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    // SAFETY: kqueue takes nothing, and the result is checked below.
    let queue = unsafe { kqueue() };
    if queue < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and nothing else owns it.
    let queue = unsafe { File::from_raw_fd(queue) };
    let mut open = Vec::new();
    for path in &watched.paths {
        let file = nearest(path, |path| {
            OpenOptions::new()
                .read(true)
                .custom_flags(EVENTS_ONLY)
                .open(path)
        })?;
        add(
            &queue,
            &Event::new(file.as_raw_fd() as usize, VNODE, CHANGES),
        )?;
        open.push(file);
    }
    if let Some(pid) = watched.session {
        // An error means that it has ended already, which the read after `ready` sees.
        let _ = add(&queue, &Event::new(pid as usize, PROCESS, EXIT));
    }
    ready()?;
    let mut event = Event::new(0, 0, 0);
    // SAFETY: there is room for one event, and a null timeout waits without end.
    match unsafe {
        kevent(
            queue.as_raw_fd(),
            ptr::null(),
            0,
            &mut event,
            1,
            ptr::null(),
        )
    } {
        1 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn add(queue: &File, event: &Event) -> io::Result<()> {
    // SAFETY: the one change lives during the call, and no events are asked for.
    match unsafe { kevent(queue.as_raw_fd(), event, 1, ptr::null_mut(), 0, ptr::null()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
