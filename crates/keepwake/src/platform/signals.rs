//! Ctrl+C, SIGTERM and SIGHUP as events of `Waiter`, so that a session ends in the normal way.

use std::ffi::{c_int, c_void};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::OnceLock;

use super::Event;

const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;

unsafe extern "C" {
    fn signal(number: c_int, handler: usize) -> usize;
    fn write(fd: c_int, data: *const c_void, len: usize) -> isize;
}

/// Never closed, because a signal can come at any moment.
static PIPE: OnceLock<(PipeReader, PipeWriter)> = OnceLock::new();

/// Gives the signal its default action back, so that a second one ends the process at once.
extern "C" fn on_signal(number: c_int) {
    let byte = number as u8;
    // SAFETY: POSIX allows both calls in a handler, and `get` only reads memory. `byte` is valid.
    unsafe {
        signal(number, SIG_DFL);
        if let Some((_, writer)) = PIPE.get() {
            write(writer.as_raw_fd(), (&raw const byte).cast(), 1);
        }
    }
}

/// From here on, the first Ctrl+C, SIGTERM or SIGHUP is an event of `Waiter`.
pub fn catch_end_signals() -> io::Result<()> {
    let _ = PIPE.set(io::pipe()?);
    for number in [SIGHUP, SIGINT, SIGTERM] {
        // SAFETY: `on_signal` has the type of a handler and calls only what is safe in one.
        unsafe {
            // `nohup` and the background jobs of a script ignore a signal on purpose.
            if signal(number, on_signal as *const () as usize) == SIG_IGN {
                signal(number, SIG_IGN);
            }
        }
    }
    Ok(())
}

/// Readable after a signal. `None` = this process does not catch signals.
pub(super) fn fd() -> Option<RawFd> {
    PIPE.get().map(|(reader, _)| reader.as_raw_fd())
}

/// Call this only when the descriptor is readable. Otherwise it blocks.
pub(super) fn event() -> io::Result<Event> {
    let mut byte = [0];
    if let Some((reader, _)) = PIPE.get() {
        let mut reader = reader;
        reader.read_exact(&mut byte)?;
    }
    Ok(if c_int::from(byte[0]) == SIGINT {
        Event::Interrupted
    } else {
        Event::Terminated
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Waiter;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    unsafe extern "C" {
        fn raise(number: c_int) -> c_int;
    }

    #[test]
    #[ignore = "runs as the child of only_the_first_ctrl_c_is_an_event"]
    fn child_gets_signals() {
        // SAFETY: each call takes a number.
        let raise = |number| assert_eq!(unsafe { raise(number) }, 0);
        // As under `nohup`.
        // SAFETY: SIG_IGN is a valid handler.
        unsafe { signal(SIGHUP, SIG_IGN) };
        catch_end_signals().unwrap();
        let dir = std::path::PathBuf::from(format!("/tmp/kwg{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut waiter = Waiter::bind(&dir, None, None).unwrap();
        raise(SIGHUP);
        raise(SIGINT);
        assert!(matches!(waiter.wait(None).unwrap(), Event::Interrupted));
        raise(SIGTERM);
        assert!(matches!(waiter.wait(None).unwrap(), Event::Terminated));
        drop(waiter);
        std::fs::remove_dir(&dir).unwrap();
        raise(SIGINT);
    }

    #[test]
    fn only_the_first_ctrl_c_is_an_event() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact"])
            .arg("platform::signals::tests::child_gets_signals")
            .output()
            .unwrap();
        // A failed check ends the child with an exit code and not with the signal.
        assert_eq!(out.status.signal(), Some(SIGINT), "{out:?}");
    }
}
