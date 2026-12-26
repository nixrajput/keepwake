//! Runs the real program. On Linux, `tests/manual/linux-tray.py` does the same with a screen of its own.
#![cfg(target_os = "macos")]

use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

#[test]
#[ignore = "it opens a real window, which can take the focus. CI runs it by name"]
fn the_window_process_ends_when_the_pipe_of_the_tray_closes() {
    // Short, because the macOS control socket path has a small limit.
    let home = format!("/tmp/kw-window-{}", std::process::id());
    std::fs::create_dir_all(&home).unwrap();
    let mut window = Command::new(env!("CARGO_BIN_EXE_keepwake-tray"))
        .arg("--settings")
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    sleep(Duration::from_secs(2));
    let early = window.try_wait().unwrap();

    drop(window.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ended = early;
    while ended.is_none() && Instant::now() < deadline {
        sleep(Duration::from_millis(20));
        ended = window.try_wait().unwrap();
    }
    if ended.is_none() {
        window.kill().unwrap();
        window.wait().unwrap();
    }
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(early, None, "the window ended before its pipe closed");
    assert!(ended.expect("the window stayed").success());
}
