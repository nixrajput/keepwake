//! Runs the `keepwake` program that sits beside this one. Never through a shell or `PATH`.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use keepwake::session::{self, EndReason, StartError};
use keepwake::settings::Settings;

use crate::model::DISPLAY_LABEL;

const MISSING: &str = "keepwake-tray cannot find keepwake. Put both programs in one folder.";
const UPDATED: &str =
    "keepwake was updated, moved or removed. Quit it, then start it again from its new place.";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const NOT_STARTED: &str =
    "keepwake could not start the session. Run 'keepwake start 1h' in a terminal to see why.";
const NOT_RESTORED: &str = "The lid setting is still changed. Try again.";
const NO_LID: &str = "keepwake could not keep the computer running with the lid closed. Try again, or \
     turn that setting off.";
const TOO_HOT: &str =
    "The computer is too hot for a lid-closed session. Let it cool down, then try again.";
const ALREADY: &str = "A session is already running. Stop it first.";
const TIMED_OUT: &str = "keepwake did not answer. Check the status, then try again.";
const DISPLAY_FLAG: &str = "--display";
const LID_FLAG: &str = "--lid";
/// Longer than the program's own wait for a new session, so only a hung program meets it.
pub const START_LIMIT: Duration = Duration::from_secs(30);
const EXIT_POLL: Duration = Duration::from_millis(20);

/// The paths of both programs. An update can replace or delete the files while the tray runs.
pub struct Programs {
    tray: PathBuf,
    cli: PathBuf,
    /// Whether `keepwake` was there at the start.
    had_cli: bool,
}

/// `main` calls it first: after an update, Linux no longer tells the right path of this program.
pub fn programs() -> Result<&'static Programs, String> {
    static PROGRAMS: OnceLock<Option<Programs>> = OnceLock::new();
    PROGRAMS
        .get_or_init(|| Some(Programs::beside(&env::current_exe().ok()?)))
        .as_ref()
        .ok_or_else(|| MISSING.into())
}

impl Programs {
    fn beside(own: &Path) -> Self {
        // The real path, the same as `keepwake tray`: a package manager may link only one program.
        // If the system cannot tell it, the given path can still work.
        let tray = fs::canonicalize(own).unwrap_or_else(|_| own.into());
        let cli = tray.with_file_name(format!("keepwake{}", env::consts::EXE_SUFFIX));
        let had_cli = cli.is_file();
        Self { tray, cli, had_cli }
    }

    /// The program that opens the window: the tray itself.
    pub fn tray(&self) -> Result<&Path, String> {
        if self.tray.is_file() {
            Ok(&self.tray)
        } else {
            Err(UPDATED.into())
        }
    }

    pub fn cli(&self) -> Result<&Path, String> {
        if self.cli.is_file() {
            Ok(&self.cli)
        } else if self.had_cli {
            Err(UPDATED.into())
        } else {
            Err(MISSING.into())
        }
    }
}

/// The arguments of a background start. `words` must already pass the duration parser.
pub fn start_args(words: &[&str], display: bool, lid: bool) -> Vec<String> {
    let mut args = vec!["start".to_string()];
    args.extend(words.iter().map(|w| w.to_string()));
    args.push("--background".into());
    if display {
        args.push(DISPLAY_FLAG.into());
    }
    if lid {
        args.push(LID_FLAG.into());
    }
    args
}

/// Also restores a lid setting that an earlier session left changed, when no session runs.
pub fn stop_args() -> Vec<String> {
    vec!["stop".into()]
}

/// Runs the program to its end, or ends it after `limit`. The error is a sentence for the person.
pub fn run(cli: &Path, args: &[String], limit: Option<Duration>) -> Result<(), String> {
    let mut command = Command::new(cli);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    leave_terminal(&mut command);
    // The tray has no console, so Windows would open one for the program.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let failed = |_| problem(None, args);
    let mut child = command.spawn().map_err(|e| match e.kind() {
        // It was there a moment ago.
        io::ErrorKind::NotFound => UPDATED.into(),
        _ => failed(e),
    })?;
    match wait(&mut child, limit).map_err(failed)? {
        None => Err(TIMED_OUT.into()),
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(problem(status.code(), args)),
    }
}

/// `None` means that the program did not end in time and was killed.
fn wait(child: &mut Child, limit: Option<Duration>) -> io::Result<Option<ExitStatus>> {
    let Some(limit) = limit else {
        return child.wait().map(Some);
    };
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(EXIT_POLL);
    }
    child.kill()?;
    child.wait()?;
    Ok(None)
}

/// A lid start asks for the password on a terminal if it has one. A tray that was started from a shell
/// still has that terminal, where nobody looks, so the program gets a session without one.
#[cfg(unix)]
fn leave_terminal(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // SAFETY: the closure calls only setsid, which is allowed between fork and exec.
    unsafe {
        command.pre_exec(|| match setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// What a failure means, by the exit code alone. The program's own text is for a terminal.
fn problem(code: Option<i32>, args: &[String]) -> String {
    let is = |error: StartError| code == Some(error.exit_code().into());
    if args == stop_args() {
        NOT_RESTORED.into()
    } else if is(StartError::AlreadyRunning(None, None)) {
        ALREADY.into()
    } else if is(StartError::Lid(String::new())) {
        NO_LID.into()
    } else {
        let has = |flag| args.iter().any(|arg| arg == flag);
        has(LID_FLAG)
            .then(lid_refusal)
            .flatten()
            .unwrap_or_else(|| {
                if cfg!(target_os = "linux") && has(DISPLAY_FLAG) {
                    without_display()
                } else {
                    NOT_STARTED.into()
                }
            })
    }
}

/// Some Linux desktops cannot keep the screen on. If something else is wrong, the next try says so.
fn without_display() -> String {
    format!("keepwake could not start the session. Turn off '{DISPLAY_LABEL}', then try again.")
}

/// Why `keepwake` refuses a lid-closed session now, if the battery or the heat is the reason.
fn lid_refusal() -> Option<String> {
    let min = Settings::load().ok()?.lid_min_battery;
    refusal(session::lid_power_problem(min)?, min)
}

fn refusal(reason: EndReason, min: u8) -> Option<String> {
    match reason {
        EndReason::LowBattery(percent) => Some(format!(
            "The battery is at {percent}%, and a lid-closed session stops at {min}%. Connect the \
             charger, then try again."
        )),
        EndReason::Overheating => Some(TOO_HOT.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_args_are_a_list_in_cli_order() {
        assert_eq!(
            start_args(&["1h", "30m"], false, false),
            ["start", "1h", "30m", "--background"]
        );
        assert_eq!(
            start_args(&["30m"], true, true),
            ["start", "30m", "--background", "--display", "--lid"]
        );
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_exit_code_alone_gives_the_message() {
        let start = args(&["start", "1h", "--background"]);
        assert_eq!(problem(Some(4), &start), ALREADY);
        assert_eq!(problem(Some(5), &start), NO_LID);
        for code in [Some(1), Some(2), None] {
            assert_eq!(problem(code, &start), NOT_STARTED);
            let display = args(&["start", "1h", "--background", "--display"]);
            let expected = if cfg!(target_os = "linux") {
                "keepwake could not start the session. Turn off 'Keep screen on', then try again."
            } else {
                NOT_STARTED
            };
            assert_eq!(problem(code, &display), expected);
        }
        assert_eq!(problem(Some(5), &stop_args()), NOT_RESTORED);
    }

    #[test]
    fn a_refused_lid_session_names_the_battery_or_the_heat() {
        assert_eq!(
            refusal(EndReason::LowBattery(9), 10).unwrap(),
            "The battery is at 9%, and a lid-closed session stops at 10%. Connect the charger, then \
             try again."
        );
        assert_eq!(refusal(EndReason::Overheating, 10).unwrap(), TOO_HOT);
        assert_eq!(refusal(EndReason::TimeUp, 10), None);
    }

    #[test]
    fn a_replaced_program_runs_and_a_deleted_one_was_updated() {
        let dir = env::temp_dir().join(format!("keepwake-tray-update-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        let (tray, cli) = (file("keepwake-tray"), file("keepwake"));
        fs::write(&tray, "old").unwrap();
        let alone = Programs::beside(&tray);
        assert_eq!(alone.cli(), Err(MISSING.into()));
        fs::write(&cli, "old").unwrap();
        assert!(alone.cli().is_ok());

        let programs = Programs::beside(&tray);
        for program in [&tray, &cli] {
            fs::write(file("new"), "new").unwrap();
            fs::rename(file("new"), program).unwrap();
        }
        assert_eq!(fs::read_to_string(programs.tray().unwrap()).unwrap(), "new");
        assert_eq!(fs::read_to_string(programs.cli().unwrap()).unwrap(), "new");

        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(programs.tray(), Err(UPDATED.into()));
        assert_eq!(programs.cli(), Err(UPDATED.into()));
    }

    #[test]
    fn a_path_that_cannot_be_resolved_is_used_as_it_is() {
        let own = env::temp_dir().join("keepwake-no-such-folder/keepwake-tray");
        assert!(fs::canonicalize(&own).is_err());
        assert_eq!(Programs::beside(&own).tray, own);
    }

    /// Runs a shell script in the place of `keepwake` and returns what `run` made of it.
    #[cfg(unix)]
    fn run_stand_in(name: &str, script: &str, args: &[String]) -> Result<(), String> {
        run_limited(name, script, args, None)
    }

    #[cfg(unix)]
    fn run_limited(
        name: &str,
        script: &str,
        args: &[String],
        limit: Option<Duration>,
    ) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;

        let dir = env::temp_dir().join(format!("keepwake-tray-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("keepwake");
        std::fs::write(&fake, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

        // On macOS a fork while another test makes the first use of libnotify crashes the child. After
        // this call that first use is over. The tray makes it long before a click can start a program.
        keepwake::platform::local_time(0);
        let result = run(&fake, args, limit);
        std::fs::remove_dir_all(&dir).unwrap();
        result
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_the_tray_finds_the_program_beside_the_real_file() {
        let dir = env::temp_dir().join(format!("keepwake-tray-link-{}", std::process::id()));
        let (real, links) = (dir.join("real"), dir.join("links"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(real.join("keepwake"), "").unwrap();
        std::fs::write(real.join("keepwake-tray"), "").unwrap();
        std::os::unix::fs::symlink(real.join("keepwake-tray"), links.join("keepwake-tray"))
            .unwrap();

        let programs = Programs::beside(&links.join("keepwake-tray"));
        let found = programs.cli().map(Path::to_path_buf);
        let expected = std::fs::canonicalize(real.join("keepwake")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Ok(expected));
    }

    #[cfg(unix)]
    #[test]
    fn the_words_of_the_program_do_not_reach_the_window() {
        let script = "echo 'keepwake: Cannot open /x/y (os error 2).' >&2; exit 4";
        assert_eq!(run_stand_in("words", script, &[]), Err(ALREADY.into()));
        // `keepwake stop` announces the restore before it can fail.
        let script = "echo 'keepwake: keepwake restores it now.' >&2; exit 5";
        let result = run_stand_in("restore", script, &stop_args());
        assert_eq!(result, Err(NOT_RESTORED.into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_program_is_killed_after_its_time_limit() {
        let started = Instant::now();
        let limit = Some(Duration::from_millis(200));
        let result = run_limited("hung", "exec sleep 30", &[], limit);
        assert_eq!(result, Err(TIMED_OUT.into()));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_run_passes_the_argument_list_to_a_stand_in_program() {
        let result = run_stand_in(
            "args",
            "[ \"$1 $2 $#\" = 'start 1h 2' ]",
            &args(&["start", "1h"]),
        );
        assert_eq!(result, Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn the_program_leaves_the_terminal_of_the_tray() {
        // A new session has no terminal, and its first process leads its own process group. Signal 0
        // only asks whether that group exists.
        assert_eq!(run_stand_in("session", "kill -0 -$$", &[]), Ok(()));
    }
}
