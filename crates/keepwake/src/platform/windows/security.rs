use std::ffi::{OsStr, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, READ_CONTROL,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::core::{BOOL, PWSTR};

use crate::duration::show_path;

const FOLDER: &str = "keepwake";
const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
/// Room for a TOKEN_USER and the longest SID (68 bytes), aligned for its pointer.
const TOKEN_USER_WORDS: usize = 16;

/// For functions that return zero on failure and set the last error.
pub fn check(result: BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// For functions that return the error code itself.
pub fn check_code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// # Safety
/// `handle` is the direct result of a call that returns a new handle, or null or -1 on failure.
pub unsafe fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller passes a new handle that nothing else closes.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Memory that Windows allocated for the caller with LocalAlloc.
pub struct Local(pub *mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an API that asks the caller to use LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

/// The user of this process as text, "S-1-5-21-...". It is the same with and without elevation.
pub fn user_sid() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: the pseudo handle is always valid, and `token` is a valid out pointer.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: OpenProcessToken succeeded, so `token` is a new handle.
    let token = unsafe { own(token) }?;
    let mut buffer = [0u64; TOKEN_USER_WORDS];
    let mut length = 0;
    // SAFETY: the pointer and the size describe `buffer`.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        )
    })?;
    // SAFETY: the call filled `buffer` with a TOKEN_USER, and u64 has its alignment.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: the SID points into `buffer`, which is still alive.
    unsafe { sid_text(user.User.Sid) }
}

/// # Safety
/// `sid` points to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text: PWSTR = null_mut();
    // SAFETY: the caller passes a valid SID, and `text` is a valid out pointer.
    check(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
    let _free = Local(text.cast());
    // SAFETY: the call returned a NUL-terminated string that lives until `_free` drops.
    Ok(unsafe { wide_text(text) })
}

/// # Safety
/// `text` points to a NUL-terminated string.
pub unsafe fn wide_text(text: *const u16) -> String {
    // SAFETY: the caller passes a NUL-terminated string.
    let units = unsafe {
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        std::slice::from_raw_parts(text, length)
    };
    String::from_utf16_lossy(units)
}

pub struct Descriptor(Local);

impl Descriptor {
    pub fn new(sddl: &str) -> io::Result<Self> {
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the text is NUL-terminated, and `descriptor` is a valid out pointer.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        Ok(Self(Local(descriptor)))
    }

    /// Valid while `self` lives. The new handle is not inheritable.
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: 0,
        }
    }
}

/// Only the user who made the pipe, or an administrator, can set this owner.
pub fn pipe_belongs_to(pipe: &impl AsRawHandle, user: &str) -> io::Result<bool> {
    let (owner, _) = access(pipe, SE_KERNEL_OBJECT)?;
    Ok(owner == user)
}

/// The owner, and every SID that the DACL lets in. `None` = an entry that is not a plain allow or deny,
/// or no DACL at all, which lets everyone in.
fn access(
    object: &impl AsRawHandle,
    kind: SE_OBJECT_TYPE,
) -> io::Result<(String, Option<Vec<String>>)> {
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is open with READ_CONTROL, and every out pointer is valid.
    check_code(unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            kind,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _free = Local(descriptor);
    // SAFETY: `owner` points into `descriptor`, which is still alive.
    let owner = unsafe { sid_text(owner) }?;
    if dacl.is_null() {
        return Ok((owner, None));
    }
    let mut allowed = Vec::new();
    // SAFETY: `dacl` points into `descriptor`, which is still alive.
    for index in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut ace = null_mut();
        // SAFETY: `index` is below AceCount, and `ace` is a valid out pointer.
        check(unsafe { GetAce(dacl, index, &mut ace) })?;
        // SAFETY: every entry starts with an ACE_HEADER.
        match u32::from(unsafe { (*ace.cast::<ACE_HEADER>()).AceType }) {
            ACCESS_ALLOWED_ACE_TYPE => {
                // SAFETY: an entry of this type is an ACCESS_ALLOWED_ACE, and its SID starts at SidStart.
                allowed.push(unsafe {
                    sid_text((&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast())
                }?);
            }
            ACCESS_DENIED_ACE_TYPE => {}
            _ => return Ok((owner, None)),
        }
    }
    Ok((owner, Some(allowed)))
}

/// `%LOCALAPPDATA%\keepwake`. Refuses a link, and a folder that another user owns or can open.
pub fn state_dir() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| {
            io::Error::other("LOCALAPPDATA is not set to a full path. Sign in to Windows again.")
        })?;
    let dir = base.join(FOLDER);
    let user = user_sid()?;
    let descriptor = Descriptor::new(&format!(
        "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;{SYSTEM_SID})"
    ))?;
    // The canonical form starts with \\?\, so a path longer than 260 characters works too.
    let path = wide(
        base.canonicalize()
            .map_err(|e| about(&base, e))?
            .join(FOLDER),
    );
    // SAFETY: the path is NUL-terminated, and `descriptor` outlives the call.
    if let Err(e) = check(unsafe { CreateDirectoryW(path.as_ptr(), &descriptor.attributes()) })
        && e.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32)
    {
        return Err(about(&dir, e));
    }
    if !is_private(&dir, &user).map_err(|e| about(&dir, e))? {
        return Err(io::Error::other(format!(
            "{} must be a folder that only you can open. Move it away, then try again.",
            show_path(&dir)
        )));
    }
    Ok(dir)
}

fn about(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", show_path(path)))
}

fn is_private(dir: &Path, user: &str) -> io::Result<bool> {
    let folder = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let attributes = folder.metadata()?.file_attributes();
    if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
        != FILE_ATTRIBUTE_DIRECTORY
    {
        return Ok(false);
    }
    let (owner, allowed) = access(&folder, SE_FILE_OBJECT)?;
    let trusted = [user, SYSTEM_SID, ADMINISTRATORS_SID];
    Ok(owner == user
        && allowed.is_some_and(|sids| sids.iter().all(|sid| trusted.contains(&sid.as_str()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("keepwake-日本-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn create(dir: &Path, sddl: &str) {
        let descriptor = Descriptor::new(sddl).unwrap();
        // SAFETY: the path is NUL-terminated, and `descriptor` outlives the call.
        check(unsafe { CreateDirectoryW(wide(dir).as_ptr(), &descriptor.attributes()) }).unwrap();
    }

    #[test]
    fn a_folder_open_to_others_is_not_private() {
        let (base, user) = (folder("open"), user_sid().unwrap());
        assert!(user.starts_with("S-1-"));
        create(&base.join("mine"), &format!("O:{user}D:P(A;;FA;;;{user})"));
        create(
            &base.join("everyone"),
            &format!("O:{user}D:P(A;;FA;;;{user})(A;;FR;;;WD)"),
        );
        assert!(is_private(&base.join("mine"), &user).unwrap());
        assert!(!is_private(&base.join("everyone"), &user).unwrap());
        assert!(!is_private(&base.join("mine"), SYSTEM_SID).unwrap());
        std::fs::write(base.join("file"), "").unwrap();
        assert!(!is_private(&base.join("file"), &user).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }
}
