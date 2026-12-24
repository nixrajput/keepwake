//! Runs the built binary in a terminal of a given width and looks for the logo above the help.
#![cfg(unix)]

use std::ffi::{CStr, c_char, c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_keepwake");
const O_RDWR: c_int = 2;
const O_NOCTTY: c_int = if cfg!(target_os = "macos") {
    0x20000
} else {
    0x100
};
const TIOCSWINSZ: c_ulong = if cfg!(target_os = "macos") {
    0x8008_7467
} else {
    0x5414
};
const WIDE: u16 = 80;
const UTF8: (&str, &str) = ("LC_ALL", "C.UTF-8");
const XTERM: (&str, &str) = ("TERM", "xterm-256color");

unsafe extern "C" {
    fn posix_openpt(flags: c_int) -> c_int;
    fn grantpt(file: c_int) -> c_int;
    fn unlockpt(file: c_int) -> c_int;
    fn ptsname(file: c_int) -> *const c_char;
    fn ioctl(file: c_int, request: c_ulong, ...) -> c_int;
}

/// Both ends of a new terminal.
fn terminal(columns: u16) -> (File, File) {
    // `ptsname` returns one shared buffer, and the tests run at the same time.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap();
    // SAFETY: each call gets the new descriptor, and the name is copied before the next call.
    let (ours, name) = unsafe {
        let ours = File::from_raw_fd(posix_openpt(O_RDWR | O_NOCTTY));
        assert_eq!(grantpt(ours.as_raw_fd()) | unlockpt(ours.as_raw_fd()), 0);
        let name = CStr::from_ptr(ptsname(ours.as_raw_fd())).to_owned();
        (ours, name)
    };
    let theirs = OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    let size = [24u16, columns, 0, 0];
    // SAFETY: the request reads four 16-bit numbers.
    let done = unsafe { ioctl(theirs.as_raw_fd(), TIOCSWINSZ, size.as_ptr()) };
    assert_eq!(done, 0);
    (ours, theirs)
}

fn command(args: &[&str], vars: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env_clear()
        .envs(vars.iter().copied())
        .stdin(Stdio::null());
    command
}

fn run(args: &[&str], columns: u16, vars: &[(&str, &str)]) -> String {
    let (mut ours, theirs) = terminal(columns);
    let mut command = command(args, vars);
    let mut child = command.stdout(theirs).spawn().unwrap();
    // The command still holds its end, and the read below ends only when every copy is closed.
    drop(command);
    let mut out = Vec::new();
    // Linux ends the read with an error when the program closes the terminal.
    let _ = ours.read_to_end(&mut out);
    assert!(child.wait().unwrap().success());
    // macOS can write two of them before a line end when the buffer of the terminal is full.
    String::from_utf8(out).unwrap().replace('\r', "")
}

/// What the same command prints into a pipe.
fn piped(args: &[&str]) -> String {
    let out = command(args, &[XTERM, UTF8]).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

const TITLE: &str = concat!("keepwake ", env!("CARGO_PKG_VERSION"));

fn bare(text: &str) -> String {
    let mut parts = text.split('\x1b');
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}

/// The text above the version, after a check that the help below it says the same as in a pipe.
fn logo(args: &[&str], columns: u16, vars: &[(&str, &str)]) -> String {
    let out = run(args, columns, vars);
    let mut at = out.find(TITLE).expect(&out);
    if out[..at].ends_with("\x1b[1m") {
        at -= "\x1b[1m".len();
    }
    let (logo, text) = out.split_at(at);
    let help = piped(args);
    let (_, usage) = help.split_once('\n').unwrap();
    assert_eq!(bare(text).splitn(3, '\n').nth(2), Some(usage));
    assert!(logo.is_empty() || (logo.starts_with('\n') && logo.ends_with("\n\n")));
    logo.to_string()
}

#[test]
fn every_form_of_the_help_shows_the_logo() {
    for args in [&[][..], &["help"], &["--help"], &["-h"]] {
        let plain = piped(args);
        assert!(plain.starts_with("keepwake - keep the computer awake"));
        assert!(!plain.contains(['█', '\x1b']));
        let logo = logo(args, WIDE, &[XTERM, UTF8]);
        assert!(
            logo.contains("█") && logo.contains("\x1b[38;5;"),
            "{args:?}"
        );
    }
}

#[test]
fn no_other_command_shows_the_logo() {
    for args in [
        &["help", "start"][..],
        &["start", "--help"],
        &["--version"],
        &["completions", "bash"],
    ] {
        assert_eq!(run(args, WIDE, &[XTERM, UTF8]), piped(args), "{args:?}");
    }
}

#[test]
fn the_colours_follow_the_terminal() {
    let full = ("COLORTERM", "truecolor");
    assert!(logo(&[], WIDE, &[XTERM, UTF8, full]).contains("\x1b[38;2;155;140;255m"));
    let plain = logo(&[], WIDE, &[("TERM", "xterm"), UTF8]);
    assert!(plain.contains("█") && !plain.contains('\x1b'));
    assert_eq!(
        logo(&[], WIDE, &[XTERM, UTF8, full, ("NO_COLOR", "1")]),
        plain
    );
}

#[test]
fn a_locale_without_utf8_gets_ascii() {
    let logo = logo(&[], WIDE, &[XTERM, ("LC_ALL", "C")]);
    assert!(logo.contains('#') && logo.is_ascii());
}

#[test]
fn a_dumb_or_narrow_terminal_gets_no_logo() {
    const ART_WIDTH: u16 = 32;
    assert_eq!(run(&[], WIDE, &[("TERM", "dumb"), UTF8]), piped(&[]));
    assert_eq!(logo(&[], ART_WIDTH - 1, &[XTERM, UTF8]), "");
    assert_ne!(logo(&[], ART_WIDTH, &[XTERM, UTF8]), "");
}
