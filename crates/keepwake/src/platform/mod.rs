//! One module per OS. Each exports the same names. The items below describe the shared contract.
//!
//! - `ProcessWatch::new` fails if nothing matches. A name matches the OS process name or the file name
//!   of the executable, exactly. The watch never counts its own process. When every watched process has
//!   exited, a name is looked up once more, and the watch continues if a new process has it.
//! - `Waiter::bind` needs the lock, so any socket that it finds is stale.
//! - `Waiter::wait` takes a Unix time, or `None` for no end. `Timeout` means that the caller must look at
//!   the clock again: the time has come, the clock was set, or nothing happened. Time asleep counts.
//! - `steady_time` is the time since a fixed moment. It counts time asleep, and no change of the clock
//!   moves it.
//! - `catch_end_signals` makes Ctrl+C and a request to end the process events of a later `Waiter`. A
//!   second one ends the process at once.
//! - `Conn::read_request` returns at most `protocol::MAX_LINE` bytes, newline included.
//! - `spawn_detached` runs the current executable. stdin and stdout are closed. stderr is piped to the
//!   caller, and the session writes to it only when its start fails. The session takes over the guard of
//!   the lid block. Linux has no guard, so there the caller keeps the block until the session is ready.
//! - `LidBlock::restore` ends the block as a drop does. It returns false if the guard did not say that the
//!   setting is back.
//! - `lock` also deletes the socket of a session that died. So a socket that refuses a connection while the
//!   lock is held belongs to a session that hangs.
//! - `request` returns `None` if there is no socket, and `ConnectionRefused` if nobody takes the connection.
//! - `lock_is_free` and `lock_holder` only look, so they work on a full disk. `lock` writes, and fails if it
//!   cannot remove the number of the last session.
//! - `lock_holder` is the PID of the process that holds the lock, or `None` if the lock is free or the file
//!   has no complete number. Only `lock_is_free` says if a session runs.
//! - `SleepBlock::end_after` is a second limit for a session that hangs. Only macOS has one.
//! - `SleepBlock::desktop_lost` is true while no desktop service holds the whole request, because none
//!   runs or one forgot it. Only Linux has a desktop to ask.
//! - `lid_changed` is true while a lid marker exists, with or without a guard.
//! - `lid_left_changed` is true if a lid marker exists and no guard runs. `restore_lid` then starts a
//!   guard that restores the saved value and exits.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod signals;
#[cfg(target_os = "windows")]
mod windows;
// Runs these tests on every OS. The file calls no Windows function.
#[cfg(all(test, not(windows)))]
#[path = "windows/pure.rs"]
mod windows_pure;

// Windows has its own type with the same calls, because std cannot pass an explicit handle list.
#[cfg(not(windows))]
pub use std::process::Child;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(unix)]
pub use signals::catch_end_signals;
#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(not(target_os = "macos"))]
impl SleepBlock {
    pub fn end_after(&self, _limit: std::time::Duration) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
impl SleepBlock {
    pub fn desktop_lost(&self) -> bool {
        false
    }
}

// The same case has the same text on every system with a lid guard.
#[cfg(not(target_os = "linux"))]
const GUARD_BUSY: &str = "Another keepwake session on this computer already uses --lid, or its lid \
     guard cannot restore the lid setting yet and keeps trying. End that session or wait, then try \
     again. You can also start without --lid.";
#[cfg(not(target_os = "linux"))]
const GUARD_STOPPED: &str = "The lid guard stopped too early. Try again.";
#[cfg(not(target_os = "linux"))]
const LID_NOT_BACK: &str = "The lid setting is not back yet, so this computer may stay awake with the \
     lid closed. Run 'keepwake status' to check it.";

/// The most time that a session has for its answer. A silent client can keep a healthy one busy for a
/// moment. `stop` asks twice, and `SILENCE_LIMIT` in `session.rs` must cover both.
const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2_200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessTarget {
    Pid(u32),
    /// The exact process name.
    Name(String),
}

pub enum Event {
    Timeout,
    Request(Conn),
    ProcessesExited,
    GuardExited,
    /// Ctrl+C.
    Interrupted,
    /// The terminal closed, or another program or the system asked this process to end.
    Terminated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub on_ac: bool,
}
