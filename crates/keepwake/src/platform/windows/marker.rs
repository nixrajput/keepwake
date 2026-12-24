use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_NAME_NORMALIZED, FILE_SHARE_READ,
    FileDispositionInfo, GetFinalPathNameByHandleW, SetFileInformationByHandle,
};

use super::pure::{MAX_MARKER, Saved, marker_line, parse_marker};
use super::security::{Descriptor, check, wide};
use crate::duration::show_path;

const FOLDER: &str = "keepwake";
const FILE: &str = "lid-restore";
/// The longest path that Windows has, in UTF-16 units.
pub const MAX_PATH_UNITS: usize = 1 << 15;
/// Any user of this computer may have to restore the lid, so every signed-in user may read, change and
/// delete the marker (0x1301bf, "Modify"). By default they may all change the lid setting itself too.
const FOLDER_ACCESS: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;AU)";

/// The lid setting belongs to the whole computer, so there is one marker for all users.
pub fn path() -> Result<PathBuf, String> {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(FOLDER).join(FILE))
        .ok_or_else(|| {
            "ProgramData is not set to a full path. Restart Windows, then try again.".into()
        })
}

/// The open marker. No other program can change or delete it while this is open.
pub struct Marker {
    path: PathBuf,
    file: Option<File>,
}

impl Marker {
    /// Opens a marker that a dead guard left, and returns its plans.
    pub fn open(path: PathBuf) -> Result<(Self, Vec<Saved>), String> {
        let mut marker = Self { path, file: None };
        let mut text = Vec::new();
        match marker.open_file(false) {
            Ok(file) => marker
                .file
                .insert(file)
                .take(MAX_MARKER + 1)
                .read_to_end(&mut text)
                .map_err(|e| marker.about("read", e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(marker.about("open", e)),
        };
        let plans = parse_marker(&text).ok_or_else(|| {
            format!(
                "{} is damaged or too large. Check the lid setting in the Windows power options, then delete this file.",
                show_path(&marker.path)
            )
        })?;
        Ok((marker, plans))
    }

    /// Returns when the line is on the disk.
    pub fn add(&mut self, saved: Saved) -> Result<(), String> {
        let mut write = || {
            if self.file.is_none() {
                self.file = Some(self.open_file(true)?);
            }
            let mut file = self.file.as_ref().expect("it was just set");
            let line = marker_line(saved);
            // The next guard refuses a larger file, and could then restore nothing.
            if file.metadata()?.len() + line.len() as u64 > MAX_MARKER {
                return Err(io::Error::other(
                    "it is full, because the power plan changed too often. Start the session again",
                ));
            }
            file.write_all(line.as_bytes())?;
            file.sync_all()
        };
        write().map_err(|e| self.about("write", e))
    }

    pub fn delete(&mut self) -> Result<(), String> {
        if let Some(file) = &self.file {
            delete(file).map_err(|e| self.about("delete", e))?;
        }
        // Windows removes the file when its last handle closes.
        self.file = None;
        Ok(())
    }

    fn about(&self, action: &str, e: io::Error) -> String {
        if e.kind() == io::ErrorKind::PermissionDenied {
            let folder = self.path.parent().unwrap_or(&self.path);
            return format!(
                "Windows does not let this account {action} {}. Ask an administrator to check the lid \
                 setting in the Windows power options and then delete the folder {}.",
                show_path(&self.path),
                show_path(folder)
            );
        }
        format!("Cannot {action} {}: {e}.", show_path(&self.path))
    }

    fn open_file(&self, new: bool) -> io::Result<File> {
        let folder = self.path.parent().expect("the path has a folder");
        if new {
            let descriptor = Descriptor::new(FOLDER_ACCESS)?;
            // SAFETY: the path is NUL-terminated, and `descriptor` outlives the call.
            match check(unsafe {
                CreateDirectoryW(wide(folder).as_ptr(), &descriptor.attributes())
            }) {
                Err(e) if e.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) => return Err(e),
                _ => {}
            }
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(new)
            .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)?;
        // Another user may own the folder and turn it into a link. An elevated guard must not follow it.
        let base = folder.parent().expect("the folder is in ProgramData");
        let expected = base.canonicalize()?.join(FOLDER).join(FILE);
        if !final_path(&file)?.eq_ignore_ascii_case(&expected.to_string_lossy())
            || !file.metadata()?.is_file()
        {
            if new {
                delete(&file)?;
            }
            return Err(io::Error::other(
                "it is a link. Ask an administrator to delete that folder",
            ));
        }
        Ok(file)
    }
}

/// Deletes the open file itself, not whatever has its name now.
fn delete(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: the handle has the right to delete, and the pointer and the size describe `info`.
    check(unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
    })
}

/// The path of the open file with every link resolved. It starts with \\?\, as `canonicalize` does.
fn final_path(file: &File) -> io::Result<String> {
    let mut buffer = vec![0; MAX_PATH_UNITS];
    // SAFETY: the handle is open, and the pointer and the length describe `buffer`.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    match buffer.get(..length) {
        Some(path) if length > 0 => Ok(String::from_utf16_lossy(path)),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_survives_its_owner_and_goes_when_deleted() {
        let base =
            std::env::temp_dir().join(format!("keepwake-日本-{}-marker", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join(FOLDER).join(FILE);
        let plan = |scheme| Saved {
            scheme,
            ac: 1,
            dc: 2,
        };
        let (mut marker, plans) = Marker::open(path.clone()).unwrap();
        assert!(plans.is_empty() && !path.exists());
        marker.add(plan(1)).unwrap();
        marker.add(plan(2)).unwrap();
        assert!(std::fs::remove_file(&path).is_err());
        drop(marker);
        let (mut marker, plans) = Marker::open(path.clone()).unwrap();
        assert_eq!(plans, [plan(1), plan(2)]);
        marker.delete().unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_marker_never_grows_beyond_its_limit_and_a_larger_one_stays() {
        let base = std::env::temp_dir().join(format!("keepwake-{}-large", std::process::id()));
        let path = base.join(FOLDER).join(FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let plan = Saved {
            scheme: 1,
            ac: 1,
            dc: 2,
        };
        let line = marker_line(plan);
        let room = MAX_MARKER as usize / line.len();
        std::fs::write(&path, line.repeat(room - 1)).unwrap();
        let (mut marker, plans) = Marker::open(path.clone()).unwrap();
        assert_eq!(plans, [plan]);
        marker.add(plan).unwrap();
        assert!(marker.add(plan).unwrap_err().contains("full"));
        drop(marker);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), line.repeat(room));
        assert!(Marker::open(path.clone()).is_ok());

        let large = line.repeat(room + 1);
        std::fs::write(&path, &large).unwrap();
        assert!(Marker::open(path.clone()).err().unwrap().contains("large"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), large);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_folder_that_is_a_link_is_refused() {
        let base = std::env::temp_dir().join(format!("keepwake-{}-junction", std::process::id()));
        let (link, target) = (base.join(FOLDER), base.join("target"));
        std::fs::create_dir_all(&target).unwrap();
        // A junction needs no administrator, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let plan = Saved {
            scheme: 1,
            ac: 1,
            dc: 2,
        };
        let (mut marker, _) = Marker::open(link.join(FILE)).unwrap();
        assert!(marker.add(plan).unwrap_err().contains("link"));
        assert!(!target.join(FILE).exists());
        std::fs::write(target.join(FILE), marker_line(plan)).unwrap();
        assert!(Marker::open(link.join(FILE)).is_err());
        std::fs::remove_dir(link).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }
}
