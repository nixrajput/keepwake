//! Ctrl+C and the end of the console as events of `Waiter`, so that a session ends in the normal way.

use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::Threading::SetEvent;

use super::pipe::new_event;
use crate::platform::Event;

/// Never closed, because Windows can call the handler at any moment.
static ENDED: OnceLock<OwnedHandle> = OnceLock::new();
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static TERMINATED: AtomicBool = AtomicBool::new(false);

/// Windows runs this in a new thread.
unsafe extern "system" fn on_console(kind: u32) -> i32 {
    let interrupted = matches!(kind, CTRL_C_EVENT | CTRL_BREAK_EVENT);
    let flag = if interrupted {
        &INTERRUPTED
    } else {
        &TERMINATED
    };
    let again = flag.swap(true, Ordering::SeqCst);
    let Some(ended) = ENDED.get().filter(|_| !again) else {
        // The next handler ends the process at once.
        return 0;
    };
    // SAFETY: the event is open for the life of the process.
    unsafe { SetEvent(ended.as_raw_handle()) };
    if interrupted {
        return 1;
    }
    // Windows ends the process when this returns, or after 5 seconds. The session exits before that.
    loop {
        std::thread::park();
    }
}

/// From here on, the first Ctrl+C and the end of the console are events of `Waiter`.
pub fn catch_end_signals() -> io::Result<()> {
    let _ = ENDED.set(new_event()?);
    // Without the handler, Ctrl+C ends the process at once, and the lid guard still restores the setting.
    // SAFETY: `on_console` has the type of a handler.
    unsafe { SetConsoleCtrlHandler(Some(on_console), 1) };
    Ok(())
}

/// Signalled after an event. `None` = this process does not catch them.
pub fn ended() -> Option<HANDLE> {
    ENDED.get().map(AsRawHandle::as_raw_handle)
}

pub fn event() -> Event {
    if TERMINATED.load(Ordering::SeqCst) {
        Event::Terminated
    } else {
        Event::Interrupted
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::platform::{Waiter, windows::process::ONE_PASSED};

    #[test]
    #[ignore = "another test starts it in a new process, because the handler is global"]
    fn first_ctrl_c() {
        catch_end_signals().unwrap();
        let dir = std::env::temp_dir().join(format!("keepwake-{}-ctrl", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut waiter = Waiter::bind(&dir, None, None).unwrap();
        // SAFETY: the handler takes a number.
        assert_eq!(unsafe { on_console(CTRL_C_EVENT) }, 1);
        assert!(matches!(waiter.wait(None).unwrap(), Event::Interrupted));
        // SAFETY: as above.
        assert_eq!(unsafe { on_console(CTRL_C_EVENT) }, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_first_ctrl_c_is_an_event_and_the_second_is_not() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact"])
            .arg("platform::windows::console::tests::first_ctrl_c")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains(ONE_PASSED), "{out:?}");
    }
}
