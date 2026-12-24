//! Calls a hook when the computer wakes up, when the tray menu opens, and then while it stays open. AppKit tracks a menu in its
//! own run loop mode, so the timer goes into the common modes, which include that one.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use crate::sync::SYNC;

type Ref = *const c_void;
type Observer = extern "C" fn(Ref, Ref, Ref, Ref, Ref);

const UTF8: u32 = 0x0800_0100;
const DELIVER_IMMEDIATELY: isize = 4;
const OPENED: &CStr = c"NSMenuDidBeginTrackingNotification";
const CLOSED: &CStr = c"NSMenuDidEndTrackingNotification";
const CAN_SLEEP: u32 = 0xe000_0270;
const WILL_SLEEP: u32 = 0xe000_0280;
const HAS_POWERED_ON: u32 = 0xe000_0300;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: Ref;
    fn CFNotificationCenterGetLocalCenter() -> Ref;
    fn CFNotificationCenterAddObserver(
        center: Ref,
        observer: Ref,
        callback: Observer,
        name: Ref,
        object: Ref,
        behaviour: isize,
    );
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopTimerCreate(
        allocator: Ref,
        first: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callback: extern "C" fn(Ref, Ref),
        context: Ref,
    ) -> Ref;
    fn CFRunLoopAddTimer(run_loop: Ref, timer: Ref, mode: Ref);
    fn CFRunLoopTimerInvalidate(timer: Ref);
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    fn CFRelease(object: Ref);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        context: Ref,
        port: *mut Ref,
        callback: extern "C" fn(Ref, u32, u32, isize),
        notifier: *mut u32,
    ) -> u32;
    fn IONotificationPortGetRunLoopSource(port: Ref) -> Ref;
    fn IOAllowPowerChange(root: u32, message: isize) -> i32;
}

thread_local! {
    static HOOK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    static TIMER: Cell<Ref> = const { Cell::new(ptr::null()) };
    static POWER: Cell<u32> = const { Cell::new(0) };
}

/// Call once, on the main thread.
pub fn install(hook: impl FnMut() + 'static) {
    HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    let observers: [(&CStr, Observer); 2] = [(OPENED, opened), (CLOSED, closed)];
    for (name, callback) in observers {
        // SAFETY: the name ends with NUL, the callback has the documented signature, and the
        // observer lives as long as the process, so it needs no removal.
        unsafe {
            let name = CFStringCreateWithCString(ptr::null(), name.as_ptr(), UTF8);
            CFNotificationCenterAddObserver(
                CFNotificationCenterGetLocalCenter(),
                ptr::null(),
                callback,
                name,
                ptr::null(),
                DELIVER_IMMEDIATELY,
            );
            CFRelease(name);
        }
    }
    follow_power();
}

fn follow_power() {
    let (mut port, mut notifier) = (ptr::null(), 0);
    // SAFETY: both out pointers are valid, and the callback has the documented signature. The port lives
    // as long as the process. A null port comes only with the result 0.
    unsafe {
        let root = IORegisterForSystemPower(ptr::null(), &mut port, power, &mut notifier);
        if root != 0 {
            POWER.set(root);
            CFRunLoopAddSource(
                CFRunLoopGetCurrent(),
                IONotificationPortGetRunLoopSource(port),
                kCFRunLoopCommonModes,
            );
        }
    }
}

extern "C" fn power(_: Ref, _: u32, message: u32, argument: isize) {
    match message {
        // Without this answer, the computer waits 30 s before it sleeps.
        CAN_SLEEP | WILL_SLEEP => {
            // SAFETY: the port is registered, and the argument belongs to this message.
            unsafe { IOAllowPowerChange(POWER.get(), argument) };
        }
        HAS_POWERED_ON => run_hook(),
        _ => {}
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

extern "C" fn tick(_: Ref, _: Ref) {
    run_hook();
}

extern "C" fn opened(_: Ref, _: Ref, _: Ref, _: Ref, _: Ref) {
    run_hook();
    if TIMER.get().is_null() {
        // SAFETY: the callback has the documented signature and reads no context. AppKit calls this on
        // the main thread, so the current run loop is the one that tracks the menu.
        unsafe {
            let first = CFAbsoluteTimeGetCurrent() + SYNC.as_secs_f64();
            let timer = CFRunLoopTimerCreate(
                ptr::null(),
                first,
                SYNC.as_secs_f64(),
                0,
                0,
                tick,
                ptr::null(),
            );
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopCommonModes);
            TIMER.set(timer);
        }
    }
}

extern "C" fn closed(_: Ref, _: Ref, _: Ref, _: Ref, _: Ref) {
    let timer = TIMER.replace(ptr::null());
    if !timer.is_null() {
        // SAFETY: the timer came from CFRunLoopTimerCreate and is released only here.
        unsafe {
            CFRunLoopTimerInvalidate(timer);
            CFRelease(timer);
        }
    }
}

/// What AppKit does, for the tests.
#[cfg(test)]
pub mod fake {
    use super::*;

    const SLICE_SECS: f64 = 0.05;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: Ref;
        fn CFNotificationCenterPostNotification(
            center: Ref,
            name: Ref,
            object: Ref,
            info: Ref,
            deliver_immediately: u8,
        );
        fn CFRunLoopRunInMode(mode: Ref, seconds: f64, return_after_source: u8) -> i32;
        fn CFRunLoopGetNextTimerFireDate(run_loop: Ref, mode: Ref) -> f64;
    }

    fn post(name: &CStr) {
        // SAFETY: the name ends with NUL, and the notification carries no object.
        unsafe {
            let name = CFStringCreateWithCString(ptr::null(), name.as_ptr(), UTF8);
            CFNotificationCenterPostNotification(
                CFNotificationCenterGetLocalCenter(),
                name,
                ptr::null(),
                ptr::null(),
                1,
            );
            CFRelease(name);
        }
    }

    pub fn open_menu() {
        post(OPENED);
    }

    pub fn close_menu() {
        post(CLOSED);
    }

    pub fn wake_up() {
        power(ptr::null(), 0, HAS_POWERED_ON, 0);
    }

    /// Runs this thread's run loop for a moment, and tells whether it still has a timer.
    pub fn run_loop_has_timer() -> bool {
        // SAFETY: the mode is a constant of CoreFoundation.
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, SLICE_SECS, 0);
            CFRunLoopGetNextTimerFireDate(CFRunLoopGetCurrent(), kCFRunLoopDefaultMode) != 0.0
        }
    }
}
