use std::ffi::c_void;

pub(super) type CfRef = *const c_void;

const UTF8: u32 = 0x0800_0100;
const NUMBER_SINT64: isize = 4;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        alloc: CfRef,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> CfRef;
    fn CFNumberCreate(alloc: CfRef, kind: isize, value: *const c_void) -> CfRef;
    fn CFRelease(value: CfRef);
    fn CFEqual(a: CfRef, b: CfRef) -> u8;
    fn CFGetTypeID(value: CfRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CfRef) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(value: CfRef, kind: isize, out: *mut c_void) -> u8;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: CfRef, key: CfRef) -> CfRef;
}

/// A Core Foundation value that this process owns one reference to. Never null.
pub(super) struct Owned(CfRef);

impl Owned {
    /// # Safety
    /// `raw` is null, or it came from a Create or Copy function and nothing else releases it.
    pub(super) unsafe fn new(raw: CfRef) -> Option<Self> {
        // Not `then_some`: it would create the value in any case, and dropping it would release null.
        (!raw.is_null()).then(|| Self(raw))
    }

    pub(super) fn string(text: &str) -> Option<Self> {
        // SAFETY: the pointer and length describe a live UTF-8 buffer, and Create gives one reference.
        unsafe {
            Self::new(CFStringCreateWithBytes(
                std::ptr::null(),
                text.as_ptr(),
                text.len() as isize,
                UTF8,
                0,
            ))
        }
    }

    pub(super) fn number(value: i64) -> Option<Self> {
        // SAFETY: `value` has the size that the kind names, and Create gives one reference.
        unsafe {
            Self::new(CFNumberCreate(
                std::ptr::null(),
                NUMBER_SINT64,
                (&raw const value).cast(),
            ))
        }
    }

    pub(super) fn raw(&self) -> CfRef {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference and releases it once.
        unsafe { CFRelease(self.0) }
    }
}

/// `None` = the dictionary has no such key.
///
/// # Safety
/// `dict` is a live value. The result is valid only while `dict` is.
pub(super) unsafe fn get(dict: CfRef, key: &str) -> Option<CfRef> {
    let key = Owned::string(key)?;
    // SAFETY: the type check proves that `dict` is a dictionary, and both values are live.
    let value = unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return None;
        }
        CFDictionaryGetValue(dict, key.raw())
    };
    (!value.is_null()).then_some(value)
}

/// # Safety
/// `value` is a live value.
pub(super) unsafe fn as_bool(value: CfRef) -> Option<bool> {
    // SAFETY: the type check runs before the typed read.
    unsafe { (CFGetTypeID(value) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(value) != 0) }
}

/// # Safety
/// `value` is a live value.
pub(super) unsafe fn as_i64(value: CfRef) -> Option<i64> {
    let mut out = 0i64;
    // SAFETY: the type check runs before the typed read, and `out` has the size that the kind names.
    unsafe {
        (CFGetTypeID(value) == CFNumberGetTypeID()
            && CFNumberGetValue(value, NUMBER_SINT64, (&raw mut out).cast()) != 0)
            .then_some(out)
    }
}

/// # Safety
/// `value` is a live value.
pub(super) unsafe fn is_string(value: CfRef, text: &str) -> bool {
    // SAFETY: CFEqual accepts live values of any type.
    Owned::string(text).is_some_and(|t| unsafe { CFEqual(value, t.raw()) != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_is_not_a_value() {
        // SAFETY: null is allowed.
        assert!(unsafe { Owned::new(std::ptr::null()) }.is_none());
    }
}
