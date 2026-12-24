use std::ffi::{c_int, c_long};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;

use super::ProcessTarget;
use super::ipc::poll_readable;
use crate::duration::show;

// The number is the same on every CPU family. glibc has no wrapper before 2.36.
const SYS_PIDFD_OPEN: c_long = 434;
const ESRCH: i32 = 3;
const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;
/// The kernel cuts a process name to this many bytes.
const COMM_LEN: usize = 15;

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
}

/// Opens a handle to one running process. The handle never refers to a later process with the same PID.
fn open(pid: u32) -> io::Result<Option<OwnedFd>> {
    // No PID is larger than this, and the kernel refuses 0.
    let Ok(pid) = c_int::try_from(pid) else {
        return Ok(None);
    };
    let flags: c_int = 0;
    // SAFETY: pidfd_open takes two integers and returns a new descriptor or -1.
    let fd = unsafe { syscall(SYS_PIDFD_OPEN, pid, flags) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(ESRCH | EINVAL) => Ok(None),
            Some(ENOSYS) => Err(io::Error::other("it needs Linux 5.3 or later")),
            _ => Err(error),
        };
    }
    // SAFETY: fd is a new descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
    // A zombie still has a PID, but it has already exited.
    let exited = poll_readable(&[fd.as_raw_fd()], false)?[0];
    Ok((!exited).then_some(fd))
}

fn has_name(pid: u32, name: &str) -> bool {
    let comm = fs::read(format!("/proc/{pid}/comm")).unwrap_or_default();
    if name.len() <= COMM_LEN && comm.strip_suffix(b"\n") == Some(name.as_bytes()) {
        return true;
    }
    // Only the owner of a process can read this link.
    let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) else {
        return false;
    };
    let file = exe.file_name().map(OsStrExt::as_bytes).unwrap_or_default();
    // The kernel adds this text when an update replaced the file.
    file.strip_suffix(b" (deleted)").unwrap_or(file) == name.as_bytes()
}

fn open_named(name: &str) -> io::Result<Vec<OwnedFd>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        // The second name check makes sure that the PID was not reused before `open`.
        if pid != std::process::id()
            && has_name(pid, name)
            && let Some(fd) = open(pid)?
            && has_name(pid, name)
        {
            found.push(fd);
        }
    }
    Ok(found)
}

pub struct ProcessWatch {
    running: Vec<OwnedFd>,
    name: Option<String>,
}

impl ProcessWatch {
    pub fn new(target: &ProcessTarget) -> Result<Self, String> {
        let fail = |e: io::Error| format!("Cannot watch the process: {e}. Try again.");
        match target {
            ProcessTarget::Pid(pid) if *pid == std::process::id() => {
                Err("keepwake cannot wait for its own process. Give another one.".into())
            }
            ProcessTarget::Pid(pid) => match open(*pid).map_err(fail)? {
                Some(fd) => Ok(Self {
                    running: vec![fd],
                    name: None,
                }),
                None => Err(format!(
                    "No process has the number {pid}. Check it, then try again."
                )),
            },
            ProcessTarget::Name(name) => {
                let running = open_named(name).map_err(fail)?;
                if running.is_empty() {
                    let hint = if name.len() > COMM_LEN {
                        " A name this long works only for your own processes. For another user's process, give the process number."
                    } else {
                        ""
                    };
                    return Err(format!(
                        "No process has the exact name '{}'. Check it, then try again.{hint}",
                        show(name)
                    ));
                }
                Ok(Self {
                    running,
                    name: Some(name.clone()),
                })
            }
        }
    }

    pub(super) fn fds(&self) -> impl Iterator<Item = RawFd> {
        self.running.iter().map(AsRawFd::as_raw_fd)
    }

    /// Takes one flag for each entry of `fds`. Forgets the processes that exited.
    pub(super) fn all_exited(&mut self, exited: &[bool]) -> io::Result<bool> {
        let mut flags = exited.iter();
        self.running.retain(|_| flags.next() != Some(&true));
        if self.running.is_empty()
            && let Some(name) = &self.name
        {
            self.running = open_named(name)?;
        }
        Ok(self.running.is_empty())
    }
}
