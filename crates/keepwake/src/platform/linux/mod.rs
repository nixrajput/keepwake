use std::ffi::{OsString, c_char, c_int, c_long};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::RawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::{Battery, Event, ProcessTarget};
use crate::clock;

mod alarm;
mod inhibit;
mod ipc;
mod lid;
mod power_source;
#[cfg(test)]
mod tests;
mod watch;

pub use alarm::steady_time;
pub use inhibit::SleepBlock;
use ipc::SOCKET;
pub use ipc::{Conn, Waiter, request};
pub use lid::{LidBlock, lid_changed, lid_left_changed, restore_lid, run_lid_guard};
pub use power_source::{battery, overheating};
pub use watch::ProcessWatch;

const APP: &str = "keepwake";
const LOCK: &str = "lock";
/// Unlike /tmp, it keeps its files when the computer restarts, so `status` can still explain a power cut.
const SHARED_DIR: &str = "/var/tmp";
/// Only for tests, so that they never meet the real session of the user. A release build ignores it,
/// because two sessions could hide from each other with it.
#[cfg(debug_assertions)]
const TEST_STATE_DIR: &str = "KEEPWAKE_TEST_STATE_DIR";
const STDERR: RawFd = 2;
const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
const SIG_IGN: usize = 1;
/// SIGTSTP, SIGTTIN and SIGTTOU. A terminal stops a program with them.
const STOP_SIGNALS: [c_int; 3] = [20, 21, 22];
// The value differs per CPU family.
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
const O_NOFOLLOW: c_int = 0o100000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "riscv64"))]
const O_NOFOLLOW: c_int = 0o400000;

#[repr(C)]
struct Tm {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: *const c_char,
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn setsid() -> c_int;
    fn signal(number: c_int, handler: usize) -> usize;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    fn strftime(buf: *mut u8, max: usize, format: *const c_char, tm: *const Tm) -> usize;
}

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { geteuid() }
}

/// Ctrl+Z would stop the timer of a session, but not what keeps the computer awake.
fn ignore_stop_signals() {
    for number in STOP_SIGNALS {
        // SAFETY: SIG_IGN is a valid handler for each of these signals.
        unsafe { signal(number, SIG_IGN) };
    }
}

/// The same folder for every program of this user. It depends on nothing that differs between a desktop,
/// SSH, cron, `su` and `sudo`: /run/user exists only during a login, and HOME can be on a network drive.
fn state_path() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os(TEST_STATE_DIR) {
        return dir.into();
    }
    Path::new(SHARED_DIR).join(format!("{APP}-{}", uid()))
}

pub fn state_dir() -> io::Result<PathBuf> {
    private_dir(state_path())
}

fn private_dir(dir: PathBuf) -> io::Result<PathBuf> {
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
            return Err(io::Error::other(format!(
                "cannot create {}: {e}",
                dir.display()
            )));
        }
        _ => {}
    }
    // Every user can write to the parent folder, so somebody else can have made this one.
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid() {
        return Err(io::Error::other(format!(
            "{} is not a folder that you own. Delete it, or ask an administrator to do so, then try again.",
            dir.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "Other users can open {0}. Run: chmod 700 '{0}'",
            dir.display()
        )));
    }
    Ok(dir)
}

/// The single-session lock. The OS frees it when the process dies.
pub struct Lock {
    _file: File,
    /// systemd-tmpfiles deletes old files in this place, but it skips a folder that somebody has locked.
    _folder: File,
}

pub fn lock(dir: &Path) -> io::Result<Option<Lock>> {
    let folder = File::open(dir)?;
    folder.lock_shared()?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(dir.join(LOCK))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = fs::remove_file(dir.join(SOCKET));
            // The number of an old session must never count for this one.
            file.set_len(0)?;
            // Only messages use the new number, so a failure here does not matter.
            let _ = writeln!(&file, "{}", std::process::id());
            Ok(Some(Lock {
                _file: file,
                _folder: folder,
            }))
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// The lock file if a session holds the lock, or `None` if the lock is free.
fn held_lock(dir: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(dir.join(LOCK))
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => Ok(Some(file)),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

pub fn lock_is_free(dir: &Path) -> io::Result<bool> {
    held_lock(dir).map(|file| file.is_none())
}

/// The PID of the process that holds the lock. `None` if the lock is free or the PID is not readable.
pub fn lock_holder(dir: &Path) -> Option<u32> {
    let file = held_lock(dir).ok()??;
    let text = io::read_to_string(file).ok()?;
    // Without its line end, the number is not complete.
    text.strip_suffix('\n')?.parse().ok()
}

/// Without this, a script that waits for its pipe or its lock file would wait for the whole session.
fn close_inherited_on_exec() -> io::Result<()> {
    for entry in fs::read_dir("/proc/self/fd")? {
        if let Some(fd) = entry?.file_name().to_str().and_then(|n| n.parse().ok())
            && fd > STDERR
        {
            // SAFETY: F_SETFD takes one integer and changes no memory. A closed descriptor is only an error.
            unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
        }
    }
    Ok(())
}

/// The session takes its own lid lock, so the caller must keep this one until the session is ready.
pub fn spawn_detached(args: &[OsString], _lid: &mut Option<LidBlock>) -> io::Result<Child> {
    close_inherited_on_exec()?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(args)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: setsid is async-signal-safe, so it is allowed between fork and exec.
    unsafe {
        command.pre_exec(|| match setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    command.spawn()
}

fn local_tm(epoch: u64) -> Option<Tm> {
    let time = i64::try_from(epoch).ok()?;
    let mut tm = MaybeUninit::<Tm>::uninit();
    // SAFETY: both pointers are valid, and tm is read only after localtime_r filled it.
    unsafe {
        if localtime_r(&time, tm.as_mut_ptr()).is_null() {
            None
        } else {
            Some(tm.assume_init())
        }
    }
}

pub fn local_time(epoch: u64) -> String {
    let Some(tm) = local_tm(epoch) else {
        return format!("@{epoch}");
    };
    let mut buf = [0u8; 64];
    let format = c"%Y-%m-%d %-I:%M:%S %p %Z";
    // SAFETY: buf has the given size, format ends with NUL, and tm is initialized.
    let len = unsafe { strftime(buf.as_mut_ptr(), buf.len(), format.as_ptr(), &tm) };
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

pub fn next_local(hour: u8, minute: u8) -> Result<u64, String> {
    clock::next_match(clock::now(), hour, minute, |time| {
        local_tm(time).map(|tm| (tm.hour * 60 + tm.min) as u32)
    })
    .ok_or_else(|| {
        "Linux could not work out the local time. Check the date and time settings.".into()
    })
}
