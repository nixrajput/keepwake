use std::os::fd::OwnedFd;
use std::process::ExitCode;
use std::time::Instant;

use super::inhibit::{ANSWER_LIMIT, FIRST_REQUEST, logind_lock};

const WHAT: &str = "handle-lid-switch";
const USAGE_ERROR: u8 = 2;

/// Keeps the system awake with the lid closed until it is dropped. logind also frees it when the
/// process dies.
pub struct LidBlock {
    _lock: OwnedFd,
}

impl LidBlock {
    pub fn take() -> Result<Self, String> {
        logind_lock(WHAT, ANSWER_LIMIT).map(|lock| Self { _lock: lock })
    }

    /// Takes a new lock. logind can ignore a lid lock when the process that asked for it has exited,
    /// so the lock of the front process would not work here.
    pub fn from_parent() -> Result<Self, String> {
        FIRST_REQUEST.get_or_init(Instant::now);
        Self::take()
    }

    /// Always true, because no setting changed.
    pub fn restore(self) -> bool {
        true
    }
}

/// The kernel closes the lock with the process, so Linux never has a changed setting to restore.
pub fn lid_changed() -> bool {
    false
}

pub fn lid_left_changed() -> bool {
    false
}

pub fn restore_lid() -> Result<(), String> {
    Ok(())
}

pub fn run_lid_guard() -> ExitCode {
    eprintln!("keepwake: Linux needs no lid guard. Run: keepwake start <duration> --lid");
    ExitCode::from(USAGE_ERROR)
}
