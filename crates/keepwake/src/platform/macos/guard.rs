//! The root side of the lid setting. It takes no arguments and starts no program. Its only input is the
//! end of file on stdin, and any other input also ends it.

use std::ffi::{CStr, c_char, c_void};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use super::cf::{self, CfRef, Owned};
use super::{EV_ADD, Kqueue, O_NOFOLLOW};
use crate::platform::GUARD_BUSY;

/// On disk and not in `/var/run`, because the setting also stays after a restart.
pub(super) const MARKER_DIR: &str = "/private/var/db/keepwake";
const MARKER: &str = "original";
const MARKER_NEW: &str = "original.new";
pub(super) const LOCK: &str = "lock";
const ON: &[u8] = b"1\n";
const OFF: &[u8] = b"0\n";

pub(super) const READY: &str = "ready";
pub(super) const RESTORED: &str = "restored";
pub(super) const ERROR_PREFIX: &str = "error ";

const CONFIRM_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
const CONFIRM_POLL: Duration = Duration::from_millis(20);
const RETRY_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 5_000 });
/// More than the guard needs to restore the setting or to report the first failure, which is about two
/// times `CONFIRM_TIMEOUT`. Keep it below `EXIT_TIMEOUT` in `session.rs`, which `keepwake stop` uses.
pub(super) const RESTORE_TIMEOUT: Duration = Duration::from_secs(8);

const STDIN: i32 = 0;
const STDOUT: i32 = 1;
pub(super) const STDERR: i32 = 2;
const ROOT: u32 = 0;
const PRIVATE_UMASK: u16 = 0o077;

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGQUIT: i32 = 3;
const SIGPIPE: i32 = 13;
const SIGTERM: i32 = 15;
pub(super) const SIG_IGN: usize = 1;

const EVFILT_SIGNAL: i16 = -6;

const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
const SLEEP_DISABLED: &str = "SleepDisabled";
const ROOT_DOMAIN: &CStr = c"IOPMrootDomain";

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CfRef;
    static kCFBooleanFalse: CfRef;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CfRef;
    fn IOServiceGetMatchingService(port: u32, matching: CfRef) -> u32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: CfRef, alloc: CfRef, options: u32)
    -> CfRef;
    fn IOObjectRelease(object: u32) -> i32;
}

unsafe extern "C" {
    fn fork() -> i32;
    fn setsid() -> i32;
    fn geteuid() -> u32;
    fn setuid(uid: u32) -> i32;
    fn setgid(gid: u32) -> i32;
    fn setgroups(count: i32, groups: *const u32) -> i32;
    fn umask(mask: u16) -> u16;
    fn close(fd: i32) -> i32;
    fn dup2(from: i32, to: i32) -> i32;
    pub(super) fn signal(number: i32, handler: usize) -> usize;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

pub(super) fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { geteuid() }
}

/// The machine setting. Tests use a file in place of the real one.
trait SleepSetting {
    /// The value that macOS saved on disk.
    fn saved(&self) -> Result<bool, String>;
    /// The value that the kernel uses now.
    fn active(&self) -> Result<bool, String>;
    fn set(&self, on: bool) -> Result<(), String>;
}

type CopySettings = unsafe extern "C" fn() -> CfRef;
type SetSetting = unsafe extern "C" fn(CfRef, CfRef) -> i32;

struct PowerSetting {
    copy: CopySettings,
    set: SetSetting,
}

impl PowerSetting {
    fn load() -> Result<Self, String> {
        // SAFETY: both types match the declarations in Apple's IOPMLibPrivate.h.
        unsafe {
            Ok(Self {
                copy: std::mem::transmute::<*mut c_void, CopySettings>(private_symbol(
                    c"IOPMCopySystemPowerSettings",
                )?),
                set: std::mem::transmute::<*mut c_void, SetSetting>(private_symbol(
                    c"IOPMSetSystemPowerSetting",
                )?),
            })
        }
    }
}

/// Looks in every linked library. Never returns a null pointer.
pub(super) fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: `name` ends with a NUL byte.
    let symbol = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

fn private_symbol(name: &CStr) -> Result<*mut c_void, String> {
    symbol(name).ok_or_else(|| {
        format!(
            "This macOS version has no {}, so keepwake cannot change the lid setting. \
             Start the session without --lid.",
            name.to_string_lossy()
        )
    })
}

fn read_bool(value: CfRef) -> Result<bool, String> {
    // SAFETY: the callers pass a value that they keep live.
    unsafe { cf::as_bool(value) }
        .ok_or_else(|| "macOS returned a lid setting that is not true or false.".into())
}

impl SleepSetting for PowerSetting {
    fn saved(&self) -> Result<bool, String> {
        // SAFETY: the Copy function gives one reference. Null means that no setting was ever saved.
        let Some(settings) = (unsafe { Owned::new((self.copy)()) }) else {
            return Ok(false);
        };
        // SAFETY: `settings` stays live until the value is read.
        unsafe { cf::get(settings.raw(), SLEEP_DISABLED) }.map_or(Ok(false), read_bool)
    }

    fn active(&self) -> Result<bool, String> {
        let unreadable = || "Cannot read the lid setting from the kernel.".to_string();
        let key = Owned::string(SLEEP_DISABLED).ok_or_else(unreadable)?;
        // SAFETY: the matching call consumes the dictionary, Create gives one reference, and the
        // service is released once.
        let value = unsafe {
            let service = IOServiceGetMatchingService(0, IOServiceMatching(ROOT_DOMAIN.as_ptr()));
            if service == 0 {
                return Err(unreadable());
            }
            let value = IORegistryEntryCreateCFProperty(service, key.raw(), std::ptr::null(), 0);
            IOObjectRelease(service);
            Owned::new(value)
        };
        read_bool(value.ok_or_else(unreadable)?.raw())
    }

    fn set(&self, on: bool) -> Result<(), String> {
        let key = Owned::string(SLEEP_DISABLED)
            .ok_or("macOS could not create a text value. Try again.")?;
        // SAFETY: the key and the constant are live values of the types that the call expects.
        let code =
            unsafe { (self.set)(key.raw(), if on { kCFBooleanTrue } else { kCFBooleanFalse }) };
        if code != 0 {
            return Err(format!(
                "macOS refused to change the lid setting (code 0x{code:08x})."
            ));
        }
        Ok(())
    }
}

/// `set` succeeds only when the disk and the kernel both show the new value.
fn set_and_confirm(setting: &impl SleepSetting, on: bool) -> Result<(), String> {
    setting.set(on)?;
    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    while !(setting.saved()? == on && setting.active()? == on) {
        if Instant::now() >= deadline {
            return Err("macOS accepted the new lid setting but did not apply it.".into());
        }
        std::thread::sleep(CONFIRM_POLL);
    }
    Ok(())
}

/// Off on disk and in the kernel. The guard only turns the setting on, so someone else turned it off.
fn is_off(setting: &impl SleepSetting) -> Result<bool, String> {
    Ok(!setting.saved()? && !setting.active()?)
}

/// The root-only folder. It exists only while the setting is changed, so any user can see that it is.
struct MarkerDir {
    dir: PathBuf,
    _lock: File,
}

impl MarkerDir {
    fn open(dir: &Path) -> Result<Self, String> {
        let failed = |e: io::Error| format!("Cannot use {}: {e}.", dir.display());
        match DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(failed(e)),
            _ => {}
        }
        let meta = fs::symlink_metadata(dir).map_err(failed)?;
        if !meta.is_dir() || meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
            return Err(format!(
                "keepwake refuses to use {}, because it is not a folder that only root can open. \
                 Check it, then delete it.",
                dir.display()
            ));
        }
        let path = dir.join(LOCK);
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&path)
            .map_err(failed)?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => return Err(GUARD_BUSY.into()),
            Err(TryLockError::Error(e)) => return Err(failed(e)),
            Ok(()) => {}
        }
        // A guard that just ended may have deleted this file. Another guard can then lock a new one.
        let same = fs::symlink_metadata(&path)
            .is_ok_and(|now| lock.metadata().is_ok_and(|mine| mine.ino() == now.ino()));
        if !same {
            return Err(GUARD_BUSY.into());
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            _lock: lock,
        })
    }

    /// The value to restore. While the setting is on, a marker that a dead guard left wins over the
    /// current value, which is only the change that the dead guard made.
    fn original(&self, setting: &impl SleepSetting) -> Result<bool, String> {
        let path = self.dir.join(MARKER);
        let off = is_off(setting)?;
        match read_no_follow(&path) {
            Ok(_) if off => {}
            Ok(text) if text == ON => return Ok(true),
            Ok(text) if text == OFF => return Ok(false),
            Ok(_) => {
                return Err(format!(
                    "{} is damaged, so keepwake does not know the original lid setting. Run \
                     'sudo pmset -a disablesleep 0' for normal sleep, then delete the file.",
                    path.display()
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot read {}: {e}.", path.display())),
        }
        let saved = setting.saved()?;
        if saved != setting.active()? {
            return Err(
                "Another program changed the lid setting without saving it, so keepwake cannot \
                 restore it later. Stop that program first."
                    .into(),
            );
        }
        self.save(saved)
            .map_err(|e| format!("Cannot write {}: {e}.", path.display()))?;
        Ok(saved)
    }

    /// The marker is complete on disk before the setting changes, so a power cut cannot lose the value.
    fn save(&self, original: bool) -> io::Result<()> {
        let new = self.dir.join(MARKER_NEW);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&new)?;
        file.write_all(if original { ON } else { OFF })?;
        file.sync_all()?;
        fs::rename(&new, self.dir.join(MARKER))?;
        File::open(&self.dir)?.sync_all()?;
        File::open(self.dir.parent().unwrap_or(Path::new("/")))?.sync_all()
    }

    fn forget(&self) -> Result<(), String> {
        let path = self.dir.join(MARKER);
        fs::remove_file(&path).map_err(|e| format!("Cannot delete {}: {e}.", path.display()))
    }
}

impl Drop for MarkerDir {
    /// Runs before the lock is released. If the marker is still there, the folder stays.
    fn drop(&mut self) {
        let _ = fs::remove_file(self.dir.join(MARKER_NEW));
        let _ = fs::remove_file(self.dir.join(LOCK));
        let _ = fs::remove_dir(&self.dir);
    }
}

fn read_no_follow(path: &Path) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)?;
    io::Read::read_to_end(&mut io::Read::take(file, 16), &mut text)?;
    Ok(text)
}

/// Ends when stdin closes or has data, or when SIGTERM arrives, as it does at shutdown.
fn watch_end() -> io::Result<Kqueue> {
    let queue = Kqueue::new()?;
    queue.watch_read(STDIN)?;
    queue.change(SIGTERM as usize, EVFILT_SIGNAL, EV_ADD, 0)?;
    Ok(queue)
}

fn say(line: &str) -> io::Result<()> {
    // SAFETY: stdout stays open for the life of the process, and ManuallyDrop never closes it.
    let mut out = ManuallyDrop::new(unsafe { File::from_raw_fd(STDOUT) });
    out.write_all(format!("{line}\n").as_bytes())
}

fn hold(setting: &impl SleepSetting, dir: &Path) -> Result<(), String> {
    let marker = MarkerDir::open(dir)?;
    let end = watch_end().map_err(|e| format!("Cannot watch the session: {e}."))?;
    let original = marker.original(setting)?;
    // `restore_lid` starts a guard whose session has already ended. The setting then never turns on.
    let ended = !matches!(end.next(Some(Duration::ZERO)), Ok(None));
    let changed = if ended {
        Ok(())
    } else {
        set_and_confirm(setting, true)
    };
    if !ended && changed.is_ok() && say(READY).is_ok() {
        // A signal does not end the wait. An error does, so that the setting is restored.
        while let Ok(None) = end.next(None) {}
    }
    restore(setting, original);
    marker.forget()?;
    changed
}

/// Returns only when the setting is back, because nobody else would restore it.
fn restore(setting: &impl SleepSetting, original: bool) {
    let mut reported = false;
    while !is_off(setting).unwrap_or(false) {
        let Err(e) = set_and_confirm(setting, original) else {
            return;
        };
        if !reported {
            let _ = say(&format!("{ERROR_PREFIX}{e}"));
            reported = true;
        }
        std::thread::sleep(RETRY_PAUSE);
    }
}

/// Everything after the guard left the launcher. The caller must exit when this returns.
fn serve(setting: &impl SleepSetting, dir: &Path) -> ExitCode {
    for number in [SIGHUP, SIGINT, SIGQUIT, SIGPIPE, SIGTERM] {
        // SAFETY: SIG_IGN is a valid handler for each of these signals.
        unsafe { signal(number, SIG_IGN) };
    }
    close_inherited();
    let result = hold(setting, dir);
    let _ = match &result {
        Ok(()) => say(RESTORED),
        Err(e) => say(&format!("{ERROR_PREFIX}{e}")),
    };
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn is_pipe(fd: i32) -> bool {
    // SAFETY: ManuallyDrop never closes the descriptor. A closed number only makes the call fail.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    file.metadata()
        .is_ok_and(|m| m.file_type().is_fifo() || m.file_type().is_socket())
}

pub(super) fn open_descriptors() -> io::Result<Vec<i32>> {
    Ok(fs::read_dir("/dev/fd")?
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect())
}

/// An inherited copy of the session's pipe end would hide the end of file from this process. A caller's
/// file would stay open, and locked, for as long as the guard runs.
fn close_inherited() {
    let Ok(open) = open_descriptors() else {
        return;
    };
    for fd in open {
        if fd > STDERR {
            // SAFETY: this process opened nothing above stderr, so no value here owns the number.
            unsafe { close(fd) };
        }
    }
}

/// The dialog route gives the user's real uid and root's effective uid. With the user's real uid, any
/// program of that user could kill the guard.
fn become_root() -> Result<(), String> {
    // SAFETY: these calls change only this process, and `ROOT` is one valid group.
    let ok = unsafe { setgroups(1, &ROOT) == 0 && setgid(ROOT) == 0 && setuid(ROOT) == 0 };
    if !ok {
        return Err(format!(
            "The lid guard could not become root: {}.",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Leaves the launcher's process group and session. When sudo ends early, it kills that whole group.
fn leave_terminal() -> io::Result<()> {
    let null = OpenOptions::new().write(true).open("/dev/null")?;
    // SAFETY: both descriptors are open, and umask and setsid change only this process.
    let ok = unsafe {
        umask(PRIVATE_UMASK);
        setsid() >= 0 && dup2(null.as_raw_fd(), STDERR) >= 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    std::env::set_current_dir("/")
}

/// Entry of the hidden `__lid-guard` command.
pub fn run_lid_guard() -> ExitCode {
    let names: Vec<_> = std::env::vars_os().map(|(name, _)| name).collect();
    for name in names {
        // SAFETY: the guard has one thread.
        unsafe { std::env::remove_var(name) };
    }
    if !is_pipe(STDIN) || !is_pipe(STDOUT) {
        eprintln!("keepwake: __lid-guard is internal. Run 'keepwake start --lid <time>'.");
        return ExitCode::FAILURE;
    }
    let fail = |message: String| {
        let _ = say(&format!("{ERROR_PREFIX}{message}"));
        ExitCode::FAILURE
    };
    if effective_uid() != ROOT {
        return fail("The lid guard needs administrator rights.".into());
    }
    if let Err(e) = become_root() {
        return fail(e);
    }
    // SAFETY: the process has one thread and has not used Core Foundation, so the child can use both.
    match unsafe { fork() } {
        -1 => fail(format!(
            "The lid guard could not start: {}.",
            io::Error::last_os_error()
        )),
        0 => {
            if let Err(e) = leave_terminal() {
                return fail(format!("The lid guard could not leave the terminal: {e}."));
            }
            match PowerSetting::load() {
                Ok(setting) => serve(&setting, Path::new(MARKER_DIR)),
                Err(e) => fail(e),
            }
        }
        _ => ExitCode::SUCCESS,
    }
}

#[cfg(test)]
mod tests;
