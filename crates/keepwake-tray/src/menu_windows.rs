//! Calls a hook when the tray menu opens, and then while it stays open. `TrackPopupMenu` runs its
//! own message loop, which dispatches thread timers.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem;
use std::ptr;

use crate::sync::SYNC;

type Handle = *mut c_void;

/// `GUITHREADINFO`.
#[repr(C)]
struct GuiThreadInfo {
    size: u32,
    flags: u32,
    windows: [Handle; 6],
    caret: [i32; 4],
}

const IN_MENU_MODE: u32 = 0x4;
/// The window class of every popup menu.
const MENU_CLASS: &str = "#32768";

#[link(name = "user32")]
unsafe extern "system" {
    fn SetTimer(
        window: Handle,
        id: usize,
        millis: u32,
        callback: extern "system" fn(Handle, u32, usize, u32),
    ) -> usize;
    fn KillTimer(window: Handle, id: usize) -> i32;
    fn GetGUIThreadInfo(thread: u32, info: *mut GuiThreadInfo) -> i32;
    fn EnumThreadWindows(
        thread: u32,
        callback: extern "system" fn(Handle, isize) -> i32,
        param: isize,
    ) -> i32;
    fn GetClassNameW(window: Handle, name: *mut u16, max: i32) -> i32;
    fn InvalidateRect(window: Handle, rect: *const c_void, erase: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

thread_local! {
    static HOOK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

/// Call once, on the main thread.
pub fn install(hook: impl FnMut() + 'static) {
    HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// The tray icon was clicked. The menu opens right after this returns.
pub fn opened() {
    run_hook();
    if TIMER.get() == 0 {
        // SAFETY: a timer without a window, with a callback of the documented signature.
        let timer = unsafe { SetTimer(ptr::null_mut(), 0, SYNC.as_millis() as u32, tick) };
        TIMER.set(timer);
    }
}

fn run_hook() {
    HOOK.with(|slot| {
        if let Ok(mut hook) = slot.try_borrow_mut()
            && let Some(hook) = hook.as_mut()
        {
            hook();
        }
    });
}

fn in_menu() -> bool {
    // SAFETY: the struct is plain data, so all zeroes is a valid value, and its size is set.
    unsafe {
        let mut info: GuiThreadInfo = mem::zeroed();
        info.size = mem::size_of::<GuiThreadInfo>() as u32;
        GetGUIThreadInfo(GetCurrentThreadId(), &mut info) != 0 && info.flags & IN_MENU_MODE != 0
    }
}

extern "system" fn tick(_: Handle, _: u32, timer: usize, _: u32) {
    if in_menu() {
        run_hook();
        // An open menu does not repaint by itself when an item changes.
        // SAFETY: the callback has the documented signature and ignores its parameter.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), redraw_menu, 0) };
    } else {
        // SAFETY: this is the timer that `opened` started.
        unsafe { KillTimer(ptr::null_mut(), timer) };
        TIMER.set(0);
    }
}

extern "system" fn redraw_menu(window: Handle, _: isize) -> i32 {
    let mut name = [0u16; 16];
    // SAFETY: the buffer has the given length, and the window came from the enumeration.
    unsafe {
        let length = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32);
        let length = usize::try_from(length).unwrap_or(0);
        if String::from_utf16_lossy(&name[..length]) == MENU_CLASS {
            InvalidateRect(window, ptr::null(), 1);
        }
    }
    1
}
