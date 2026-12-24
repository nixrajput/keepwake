//! Runs one test again in a child process whose HOME is an empty temporary folder.

use std::process::Command;
use std::{env, fs, thread};

const INSIDE: &str = "KEEPWAKE_TEST_HOME";

/// Call it first in a test: `if in_temp_home() { return; }`.
/// It returns false in the child, which then runs the body of the test.
pub fn in_temp_home() -> bool {
    if env::var_os(INSIDE).is_some() {
        return false;
    }
    if cfg!(all(target_os = "linux", not(debug_assertions))) {
        panic!("A release build uses the real state folder. Run this test without --release.");
    }
    let test = thread::current()
        .name()
        .expect("a test thread has the name of its test")
        .to_owned();
    // Short, because the macOS control socket path has a small limit.
    let home = format!(
        "/tmp/kw-{}-{:x}",
        std::process::id(),
        test.len() * 31 + test.bytes().map(usize::from).sum::<usize>()
    );
    fs::create_dir_all(&home).unwrap();
    let output = Command::new(env::current_exe().unwrap())
        .args([&test, "--exact", "--nocapture"])
        .env(INSIDE, "1")
        .env("HOME", &home)
        .env("KEEPWAKE_TEST_STATE_DIR", format!("{home}/state"))
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    fs::remove_dir_all(&home).unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
