//! Waits for a change with the change notifications of the folders, the end of the session's process,
//! and the wake-up of the computer.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use keepwake::session;

use crate::app;
use crate::sync::SYNC;
use crate::watch::{Watched, nearest};

type Handle = *mut c_void;

/// File names, folder names, sizes and the time of the last write.
const CHANGES: u32 = 0x1 | 0x2 | 0x8 | 0x10;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FOREVER: u32 = u32::MAX;
const FAILED: u32 = u32::MAX;
const CALLBACK: u32 = 2;
const RESUMED: u32 = 0x12;

/// `DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS`.
#[repr(C)]
struct Subscriber {
    callback: extern "system" fn(Handle, u32, Handle) -> u32,
    context: Handle,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FindFirstChangeNotificationW(path: *const u16, subfolders: i32, filter: u32) -> Handle;
    fn FindCloseChangeNotification(change: Handle) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateEventW(security: Handle, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, millis: u32) -> u32;
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn PowerRegisterSuspendResumeNotification(
        flags: u32,
        subscriber: *const Subscriber,
        registration: *mut Handle,
    ) -> u32;
}

struct Owned(Handle, unsafe extern "system" fn(Handle) -> i32);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle is open, only this value owns it, and the function is the one for its kind.
        unsafe { (self.1)(self.0) };
    }
}

pub fn wait(watched: &Watched, ready: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let mut owned = Vec::new();
    for path in &watched.paths {
        owned.push(nearest(path, folder)?);
    }
    if let Some(pid) = watched.session {
        // SAFETY: the call takes three integers. Null means that the process has ended already.
        let process = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if !process.is_null() {
            owned.push(Owned(process, CloseHandle));
        }
    }
    let mut handles: Vec<Handle> = owned.iter().map(|owned| owned.0).collect();
    handles.extend(resumed());
    ready()?;
    // A starting session opens its pipe after its last change of a file.
    let starting = app::session_runs() && matches!(session::status(), Ok(None));
    let limit = if starting {
        SYNC.as_millis() as u32
    } else {
        FOREVER
    };
    // SAFETY: every handle is open during the call, and the count is right.
    let result =
        unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, limit) };
    if result == FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn folder(path: &Path) -> io::Result<Owned> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the path ends with NUL.
    let change = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, CHANGES) };
    if change as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(Owned(change, FindCloseChangeNotification))
}

/// An event that Windows sets when the computer wakes up. It lives as long as the process.
fn resumed() -> Option<Handle> {
    static EVENT: OnceLock<usize> = OnceLock::new();
    let event = *EVENT.get_or_init(|| {
        // SAFETY: an event without a name that resets itself. Both live as long as the process.
        unsafe {
            let event = CreateEventW(ptr::null_mut(), 0, 0, ptr::null());
            if !event.is_null() {
                let subscriber = Box::leak(Box::new(Subscriber {
                    callback: on_power,
                    context: event,
                }));
                let mut registration = ptr::null_mut();
                PowerRegisterSuspendResumeNotification(CALLBACK, subscriber, &mut registration);
            }
            event as usize
        }
    });
    (event != 0).then_some(event as Handle)
}

extern "system" fn on_power(event: Handle, kind: u32, _: Handle) -> u32 {
    if kind == RESUMED {
        // SAFETY: the context is the event of `resumed`, which is never closed.
        unsafe { SetEvent(event) };
    }
    0
}
