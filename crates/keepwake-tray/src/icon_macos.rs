//! Gives the menu bar icon a picture for screens with one pixel per point and one for Retina
//! screens. The tray crate takes only one, and AppKit would blur it on the other kind of screen.

use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;
use std::ptr;

use tray_icon::{Icon, TrayIcon};

use crate::icon;

/// The icon is this many points high and wide.
const POINTS: u32 = 20;
const RETINA: u32 = 2;

type Object = *const c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> Object;
    fn objc_msgSend();
    fn objc_retain(object: Object) -> Object;
    fn objc_release(object: Object);
}

/// # Safety
/// `object` is null or a live object with a method `name` that takes no argument and returns an object.
unsafe fn get(object: Object, name: &CStr) -> Object {
    // SAFETY: the caller promises the method, and a message to null returns null.
    unsafe {
        let send: extern "C" fn(Object, Object) -> Object = transmute(objc_msgSend as *const ());
        send(object, sel_registerName(name.as_ptr()))
    }
}

pub fn picture(active: bool, scale: u32) -> Option<Icon> {
    let icon = icon::tray(active, POINTS * scale, icon::TEMPLATE)?;
    Icon::from_rgba_with_scale(icon.rgba, icon.width, icon.height, f64::from(scale)).ok()
}

/// Call on the main thread.
pub fn show(tray: &TrayIcon, active: bool) -> bool {
    let set = |scale| {
        picture(active, scale).is_some_and(|icon| tray.set_icon_templated(Some(icon)).is_ok())
    };
    let Some(item) = tray.ns_status_item() else {
        return set(RETINA);
    };
    // SAFETY: the status item lives until the end of this function, and `button` and `image` return
    // an object or null.
    let image = || unsafe { get(get(ptr::from_ref(&*item).cast(), c"button"), c"image") };
    if !set(1) {
        return false;
    }
    // SAFETY: the next `set` replaces the small image, so it is retained until its picture has moved.
    let small = unsafe { objc_retain(image()) };
    let shown = set(RETINA);
    let large = image();
    // SAFETY: both are images of the main thread. `addRepresentation:` retains its argument, which
    // `firstObject` returns as null only for an empty image.
    unsafe {
        let picture = get(get(small, c"representations"), c"firstObject");
        if shown && !picture.is_null() {
            let send: extern "C" fn(Object, Object, Object) = transmute(objc_msgSend as *const ());
            send(
                large,
                sel_registerName(c"addRepresentation:".as_ptr()),
                picture,
            );
        }
        objc_release(small);
    }
    shown
}
