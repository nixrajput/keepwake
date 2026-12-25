//! The sizes and the colour that Windows wants for icons, and the window icon from `icon.res` in the
//! program.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem;
use std::ptr;

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

type Handle = *mut c_void;

const SM_CXICON: i32 = 11;
const SM_CXSMICON: i32 = 49;
const IMAGE_ICON: u32 = 1;
/// With `LR_SHARED`, Windows returns the first size that was loaded, whatever size a call asks for.
const NOT_SHARED: u32 = 0;
const WM_SETICON: u32 = 0x80;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
/// The number of the icon in `icon.res`.
const APP_ICON: usize = 1;
/// `HKEY_CURRENT_USER`, a 32-bit number that Windows extends with its sign.
const CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
const COLOURS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const LIGHT_TASKBAR: &str = "SystemUsesLightTheme";
const RRF_RT_REG_DWORD: u32 = 0x10;
const WM_SETTINGCHANGE: u32 = 0x1a;
/// What a `WM_SETTINGCHANGE` names when the colours change.
const COLOURS_CHANGED: &str = "ImmersiveColorSet";
const SUBCLASS: usize = 1;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn LoadImageW(
        module: Handle,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Handle;
    fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

type Subclass = extern "system" fn(Handle, u32, usize, isize, usize, usize) -> isize;

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(window: Handle, callback: Subclass, id: usize, data: usize) -> i32;
    fn DefSubclassProc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        root: isize,
        key: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut u32,
        size: *mut u32,
    ) -> u32;
}

thread_local! {
    static CHANGED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Whether the taskbar is light, or nothing if Windows does not say.
pub fn light_taskbar() -> Option<bool> {
    let (key, name) = (wide(COLOURS_KEY), wide(LIGHT_TASKBAR));
    let mut value = 0;
    let mut size = mem::size_of::<u32>() as u32;
    // SAFETY: both names end with NUL, and the flag allows only a value of 4 bytes.
    let error = unsafe {
        RegGetValueW(
            CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            &mut value,
            &mut size,
        )
    };
    (error == 0).then_some(value != 0)
}

/// Windows tells every top-level window about new colours, so the hidden window of the tray listens.
/// Call once, on the thread of that window.
pub fn follow_colours(window: Handle, changed: impl Fn() + 'static) {
    CHANGED.with(|slot| *slot.borrow_mut() = Some(Box::new(changed)));
    // SAFETY: the window is live and of this thread, and the callback has the documented signature.
    unsafe { SetWindowSubclass(window, listen, SUBCLASS, 0) };
}

extern "system" fn listen(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    _: usize,
    _: usize,
) -> isize {
    // SAFETY: with this message, the parameter is null or a text that ends with NUL.
    if message == WM_SETTINGCHANGE && unsafe { names_colours(lparam as *const u16) } {
        CHANGED.with(|slot| {
            if let Some(changed) = slot.borrow().as_ref() {
                changed();
            }
        });
    }
    // SAFETY: these are the parameters that Windows gave this callback.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// # Safety
/// `text` is null or ends with NUL.
unsafe fn names_colours(text: *const u16) -> bool {
    // SAFETY: the comparison ends at the first difference, so it never reads past the NUL.
    !text.is_null()
        && wide(COLOURS_CHANGED)
            .iter()
            .enumerate()
            .all(|(at, unit)| unsafe { *text.add(at) } == *unit)
}

/// The size of a tray icon at the scale of this computer.
pub fn tray_size() -> u32 {
    // SAFETY: it takes a number and reads a setting.
    unsafe { GetSystemMetrics(SM_CXSMICON) }.unsigned_abs()
}

/// Windows picks the size that fits from the program. eframe would scale one picture instead.
pub fn set_window_icon(window: &impl HasWindowHandle) {
    let Ok(RawWindowHandle::Win32(window)) = window.window_handle().map(|handle| handle.as_raw())
    else {
        return;
    };
    for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        let icon = load_icon(metric);
        if !icon.is_null() {
            // SAFETY: the window is live, and the icon lives as long as the process.
            unsafe { SendMessageW(window.hwnd.get() as Handle, WM_SETICON, kind, icon as isize) };
        }
    }
}

/// Loads the app icon at the size of this metric. Nothing frees it, so call it once for each metric.
fn load_icon(metric: i32) -> Handle {
    // SAFETY: a small number as the name means a resource number.
    unsafe {
        let size = GetSystemMetrics(metric);
        LoadImageW(
            GetModuleHandleW(ptr::null()),
            ptr::without_provenance(APP_ICON),
            IMAGE_ICON,
            size,
            size,
            NOT_SHARED,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ICONINFO`.
    #[repr(C)]
    struct IconInfo {
        is_icon: i32,
        hot_spot: [u32; 2],
        mask: Handle,
        colour: Handle,
    }

    /// `BITMAP`.
    #[repr(C)]
    struct Bitmap {
        kind: i32,
        width: i32,
        height: i32,
        row_bytes: i32,
        planes: u16,
        pixel_bits: u16,
        bits: Handle,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetIconInfo(icon: Handle, info: *mut IconInfo) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn GetObjectW(object: Handle, size: i32, data: *mut Bitmap) -> i32;
    }

    fn size_of_picture(icon: Handle) -> (i32, i32) {
        // SAFETY: both structs are plain data, so all zeroes is a valid value, and each call gets one of
        // the right size. The bitmaps go with the test process.
        unsafe {
            let (mut info, mut bitmap): (IconInfo, Bitmap) = mem::zeroed();
            assert_ne!(GetIconInfo(icon, &mut info), 0);
            let size = mem::size_of::<Bitmap>() as i32;
            assert_eq!(GetObjectW(info.colour, size, &mut bitmap), size);
            (bitmap.width, bitmap.height)
        }
    }

    #[test]
    fn each_window_icon_has_a_picture_of_its_own_size() {
        // In the order of `set_window_icon`: the small icon must not decide the size of the large one.
        let icons = [SM_CXSMICON, SM_CXICON].map(|metric| (metric, load_icon(metric)));
        let sizes = icons.map(|(metric, icon)| {
            assert!(!icon.is_null(), "no icon in the program");
            // SAFETY: it takes a number and reads a setting.
            let wanted = unsafe { GetSystemMetrics(metric) };
            assert_eq!(size_of_picture(icon), (wanted, wanted));
            wanted
        });
        assert!(sizes[0] < sizes[1], "{sizes:?}");
    }

    #[test]
    fn only_the_message_about_colours_counts() {
        for (text, expected) in [
            (COLOURS_CHANGED, true),
            ("ImmersiveColor", false),
            ("ImmersiveColorSet2", false),
            ("Policy", false),
            ("", false),
        ] {
            // SAFETY: the text ends with NUL.
            assert_eq!(
                unsafe { names_colours(wide(text).as_ptr()) },
                expected,
                "{text}"
            );
        }
        // SAFETY: null is allowed.
        assert!(!unsafe { names_colours(ptr::null()) });
    }
}
