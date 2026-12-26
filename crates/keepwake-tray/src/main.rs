// Without this, Windows opens a console window beside the tray.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

mod app;
mod icon;
#[cfg(target_os = "macos")]
mod icon_macos;
#[cfg(windows)]
mod icon_windows;
mod launch;
#[cfg(target_os = "macos")]
mod menu_macos;
#[cfg(windows)]
mod menu_windows;
mod model;
mod shell;
mod sync;
#[cfg(all(test, unix))]
mod test_home;
#[cfg(not(target_os = "linux"))]
mod tray;
#[cfg(target_os = "linux")]
mod tray_linux;
mod watch;
#[cfg(target_os = "linux")]
mod watch_linux;
#[cfg(target_os = "macos")]
mod watch_macos;
#[cfg(windows)]
mod watch_windows;
mod window;

use window::Notice;

const TRAY_LOCK: &str = "tray.lock";
const NOTICE_LOCK: &str = "tray-notice.lock";
const ALREADY_RUNS: &str = "keepwake already runs. Look for its cup icon in the menu bar or tray.";

fn main() -> ExitCode {
    let _ = launch::programs();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => tray_app(shell::run, window::show),
        [arg] if arg == window::ARG => window::run(None),
        [arg, message] if arg == window::PROBLEM_ARG => {
            let message = message.to_string_lossy().into_owned();
            one_notice(|| window::run(Some(Notice::Problem(message))))
        }
        _ => {
            eprintln!("keepwake-tray takes no arguments. Start it without any.");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("keepwake-tray: {message}");
            ExitCode::FAILURE
        }
    }
}

/// One tray per user. A second start shows a window, because `keepwake tray` hides what it prints.
fn tray_app<W: FnOnce(Notice) -> Result<(), String>>(
    tray: impl FnOnce() -> Result<(), String>,
    window: W,
) -> Result<(), String> {
    // `keepwake tray` hides what this program prints, so a window shows why it did not start.
    let show = |window: W, message: String| {
        let _ = window(Notice::Problem(message.clone()));
        Err(message)
    };
    let lock = match app::only_one(TRAY_LOCK) {
        Ok(lock) => lock,
        Err(message) => return show(window, message),
    };
    match lock {
        Some(_lock) => match tray() {
            Ok(()) => Ok(()),
            Err(message) => show(window, message),
        },
        None => {
            eprintln!("keepwake-tray: {ALREADY_RUNS}");
            one_notice(|| window(Notice::Info(ALREADY_RUNS)))
        }
    }
}

/// Runs the window unless another notice is open, so that repeated starts do not pile up windows.
fn one_notice(window: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    match app::only_one(NOTICE_LOCK).or_else(|_| app::only_one_beside_settings(NOTICE_LOCK)) {
        Ok(None) => Ok(()),
        // Without any lock, a second window is better than none.
        Ok(Some(_)) | Err(_) => window(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::test_home::in_temp_home;

    #[test]
    fn a_second_start_opens_a_window_and_no_second_tray() {
        if in_temp_home() {
            return;
        }
        let mut opened = None;
        let first = tray_app(
            || {
                // A second start while the first one runs.
                tray_app(
                    || panic!("a second tray"),
                    |notice| {
                        opened = Some(notice);
                        Ok(())
                    },
                )
            },
            |_| panic!("the first start needs no window"),
        );
        assert_eq!(first, Ok(()));
        assert_eq!(opened, Some(Notice::Info(ALREADY_RUNS)));
    }

    #[test]
    fn repeated_problems_open_one_window() {
        if in_temp_home() {
            return;
        }
        let dir = keepwake::platform::state_dir().unwrap();
        // With a state folder that works, and with one that is refused.
        for mode in [0o700, 0o755] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            let mut opened = 0;
            one_notice(|| {
                opened += 1;
                one_notice(|| panic!("a second window"))
            })
            .unwrap();
            assert_eq!(opened, 1);
        }
    }

    #[test]
    fn a_refused_state_folder_is_shown_in_a_window() {
        if in_temp_home() {
            return;
        }
        let dir = keepwake::platform::state_dir().unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut opened = None;
        let result = tray_app(
            || panic!("no tray without a state folder"),
            |notice| {
                opened = Some(notice);
                Ok(())
            },
        );
        let message = result.unwrap_err();
        assert_eq!(opened, Some(Notice::Problem(message)));
    }
}
