use std::fmt::Display;
use std::io::{self, Write};
use std::process::{Command as Process, ExitCode, Stdio};

use keepwake::args::{self, Command};
use keepwake::protocol::Status;
use keepwake::session::{self, EndReason, Limit, StartError, StartOptions};
use keepwake::settings::Settings;
use keepwake::{clock, completions, duration, platform};

mod banner;

const EXIT_ERROR: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_NOT_RUNNING: u8 = 3;
const EXIT_LID: u8 = 5;

const NOT_RUNNING: &str = "Not running.";
const DESKTOP_LOST: &str = "\n  desktop: no desktop service holds the whole request, so the computer or its screen can still go \
     to sleep";
const LID_GUARD_RUNS: &str = "Warning: a lid guard still keeps this computer awake with the lid \
     closed. Either a session of another user needs it, or it cannot restore the lid setting yet and \
     keeps trying. A full disk can cause that.";
const LID_RESTORE: &str = "A session left the lid setting changed. keepwake restores it now.";
const LID_RESTORED: &str = "The lid setting is restored.";
const CAN_SLEEP: &str = "The computer can sleep again.";
const LID_LEFT_CHANGED: &str =
    "Warning: an earlier session left the lid setting changed. Run 'keepwake stop' to restore it.";

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1).collect()) {
        Ok(command) => command,
        Err(e) => {
            return fail(
                EXIT_USAGE,
                format!("{e}\nRun 'keepwake help' to see the usage."),
            );
        }
    };
    match command {
        Command::Help(text) => {
            let dressed = (text == args::HELP).then(|| banner::help(text)).flatten();
            say(dressed.as_deref().unwrap_or(text));
        }
        Command::Version => say(format!("keepwake {}", env!("CARGO_PKG_VERSION"))),
        Command::Start {
            options,
            background,
        } => return start(options, background),
        Command::Status => return status(),
        Command::Stop => return stop(),
        Command::Tray => return tray(),
        Command::Completions(shell) => say(completions::script(shell).trim_end()),
        Command::Hold(args) => {
            if let Some((code, text)) = hold_failure(session::run_detached(&args)) {
                // The front process reads this text and adds its own prefix.
                let _ = writeln!(io::stderr(), "{text}");
                return ExitCode::from(code);
            }
        }
        Command::LidGuard => return platform::run_lid_guard(),
    }
    ExitCode::SUCCESS
}

/// Prints a line. Unlike `println!`, a closed output does not end the program.
fn say(text: impl Display) {
    let _ = writeln!(io::stdout(), "{text}");
}

fn fail(code: u8, text: impl Display) -> ExitCode {
    let _ = writeln!(io::stderr(), "keepwake: {text}");
    ExitCode::from(code)
}

fn message(error: &StartError) -> String {
    match error {
        StartError::Runtime(text) | StartError::Lid(text) => text.clone(),
        StartError::AlreadyRunning(status, pid) => {
            let end = status.as_ref().and_then(|status| status.end);
            let details = match (pid, end) {
                (Some(pid), Some(end)) => {
                    format!(" (pid {pid}, until {})", platform::local_time(end))
                }
                (Some(pid), None) => format!(" (pid {pid})"),
                (None, _) => String::new(),
            };
            format!("A session already runs{details}. Run 'keepwake stop' first.")
        }
    }
}

fn warn_about_lid() {
    if platform::lid_left_changed() {
        let _ = writeln!(io::stderr(), "keepwake: {LID_LEFT_CHANGED}");
    }
}

/// `session` is the running session of this user.
fn warn_about_other_guard(session: Option<&Status>) {
    if session::other_guard_runs(session) {
        let _ = writeln!(io::stderr(), "keepwake: {LID_GUARD_RUNS}");
    }
}

fn start(mut options: StartOptions, background: bool) -> ExitCode {
    warn_about_lid();
    match Settings::load() {
        Ok(settings) => {
            options.display |= settings.display;
            options.lid |= settings.lid;
        }
        Err(e) => return fail(EXIT_ERROR, e),
    }
    let result = if background {
        session::start_background(&options).map(|status| {
            let Some(status) = status else {
                say_ended("The session has already ended.");
                return ExitCode::SUCCESS;
            };
            say(format!(
                "Awake in the background {} (pid {}). Run 'keepwake stop' to end.{}",
                span(&options, &status),
                status.pid,
                lid_note(options.lid)
            ));
            warn_about_other_guard(Some(&status));
            ExitCode::SUCCESS
        })
    } else {
        session::run(&options, |status| {
            say(format!(
                "Awake {} (pid {}). Press Ctrl+C or run 'keepwake stop' to end.{}",
                span(&options, status),
                status.pid,
                lid_note(options.lid)
            ));
            warn_about_other_guard(Some(status));
        })
        .map(report_end)
    };
    result.unwrap_or_else(|e| fail(e.exit_code(), message(&e)))
}

/// Linux frees its lid lock by itself, so only the other systems can leave the setting changed.
fn lid_note(lid: bool) -> &'static str {
    if lid && !cfg!(target_os = "linux") {
        "\nAfter a power cut or a forced end of the lid guard, 'keepwake stop' restores the lid setting."
    } else {
        ""
    }
}

fn span(options: &StartOptions, status: &Status) -> String {
    let end = status.end.map(platform::local_time).unwrap_or_default();
    match &options.limit {
        Limit::For(secs) => format!("for {}, until {end}", duration::format(*secs)),
        Limit::Until(_) => format!("until {end}"),
        Limit::While(platform::ProcessTarget::Pid(pid)) => format!("until process {pid} exits"),
        Limit::While(platform::ProcessTarget::Name(name)) => {
            format!("until every process named '{}' exits", duration::show(name))
        }
    }
}

/// Says that the computer can sleep again only if that is true.
fn say_ended(text: &str) {
    if platform::lid_changed() {
        say(text);
        warn_about_lid();
        warn_about_other_guard(None);
    } else {
        say(format!("{text} {CAN_SLEEP}"));
    }
}

fn report_end(reason: EndReason) -> ExitCode {
    match end_text(reason) {
        Ok(text) => {
            say_ended(text);
            ExitCode::SUCCESS
        }
        Err(text) => ExitCode::from(report_early_end(
            &text,
            platform::lid_left_changed(),
            &mut io::stderr(),
        )),
    }
}

/// Returns the exit code.
fn report_early_end(text: &str, lid_left_changed: bool, err: &mut impl Write) -> u8 {
    let _ = writeln!(err, "keepwake: {text}");
    if lid_left_changed {
        let _ = writeln!(err, "keepwake: {LID_LEFT_CHANGED}");
    }
    EXIT_ERROR
}

/// `Err` = the session ended early.
fn end_text(reason: EndReason) -> Result<&'static str, String> {
    match reason {
        EndReason::TimeUp => Ok("The time is up."),
        EndReason::Stopped => Ok("Stopped."),
        EndReason::ProcessesExited => Ok("The process exited."),
        EndReason::Terminated => Err(
            "The session ended early because the terminal closed, or the system or another program \
             ended it."
                .into(),
        ),
        EndReason::GuardExited => {
            Err("The session ended early because the lid guard stopped. Start it again.".into())
        }
        EndReason::LowBattery(percent) => Err(format!(
            "The session ended early because the battery is at {percent}%."
        )),
        EndReason::Overheating => {
            Err("The session ended early because the computer is too hot.".into())
        }
    }
}

/// The exit code and the text of a detached session that failed or ended early.
fn hold_failure(result: Result<EndReason, StartError>) -> Option<(u8, String)> {
    match result {
        Ok(reason) => end_text(reason).err().map(|text| (EXIT_ERROR, text)),
        Err(e) => Some((e.exit_code(), message(&e))),
    }
}

fn status() -> ExitCode {
    warn_about_lid();
    match session::status() {
        Ok(Some(status)) => {
            let desktop = if session::desktop_lost() {
                DESKTOP_LOST
            } else {
                ""
            };
            say(describe(&status, clock::now()) + desktop);
            warn_about_other_guard(Some(&status));
            ExitCode::SUCCESS
        }
        Ok(None) => {
            warn_about_other_guard(None);
            match session::last_early_end() {
                Ok(Some(end)) => {
                    say(format!("Not running. {end}"));
                    ExitCode::from(EXIT_NOT_RUNNING)
                }
                Ok(None) => not_running(),
                Err(e) => fail(EXIT_ERROR, e),
            }
        }
        Err(e) => fail(EXIT_ERROR, e),
    }
}

fn describe(status: &Status, now: u64) -> String {
    let mut text = format!(
        "Running (pid {})\n  started: {}",
        status.pid,
        platform::local_time(status.start)
    );
    match status.end {
        Some(end) => {
            let left = duration::format(end.saturating_sub(now));
            text += &format!(
                "\n  ends:    {}\n  left:    {left}",
                platform::local_time(end)
            );
        }
        None => {
            text += "\n  ends:    when the watched process exits";
        }
    }
    if status.display {
        text += "\n  display: stays on";
    }
    if status.lid {
        text += "\n  lid:     stays awake when closed";
    }
    text
}

fn stop() -> ExitCode {
    let stopped = session::stop();
    let left_changed = platform::lid_left_changed();
    if stopped.is_err() {
        warn_about_lid();
    }
    let result = stop_result(stopped, left_changed, || {
        // First, because the restore can ask for a password.
        let _ = writeln!(io::stderr(), "keepwake: {LID_RESTORE}");
        platform::restore_lid()
    });
    let (out, err) = (&mut io::stdout(), &mut io::stderr());
    ExitCode::from(report_stop(
        result,
        session::status,
        session::other_guard_runs,
        out,
        err,
    ))
}

/// Returns the exit code.
fn report_stop(
    result: Result<String, (u8, String)>,
    status: impl FnOnce() -> Result<Option<Status>, String>,
    other_guard_runs: impl FnOnce(Option<&Status>) -> bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let code = match result {
        Ok(text) => {
            let _ = writeln!(out, "{text}");
            0
        }
        Err((EXIT_NOT_RUNNING, _)) => {
            let _ = writeln!(out, "{NOT_RUNNING}");
            EXIT_NOT_RUNNING
        }
        Err((code, text)) => {
            // The text says what is wrong, and a session that hangs would not answer now either.
            let _ = writeln!(err, "keepwake: {text}");
            return code;
        }
    };
    // A new session can already run here. If it does not answer, it can be the one that needs the guard.
    if status().is_ok_and(|status| other_guard_runs(status.as_ref())) {
        let _ = writeln!(err, "keepwake: {LID_GUARD_RUNS}");
    }
    code
}

/// Also restores a lid setting that a session left changed.
fn stop_result(
    stopped: Result<Option<u32>, String>,
    lid_left_changed: bool,
    restore_lid: impl FnOnce() -> Result<(), String>,
) -> Result<String, (u8, String)> {
    let text = match stopped.map_err(|e| (EXIT_ERROR, e))? {
        Some(pid) => format!("Stopped (pid {pid})."),
        None if lid_left_changed => "No session ran.".into(),
        None => return Err((EXIT_NOT_RUNNING, String::new())),
    };
    if !lid_left_changed {
        return Ok(text);
    }
    restore_lid()
        .map(|()| format!("{text} {LID_RESTORED}"))
        .map_err(|e| {
            (
                EXIT_LID,
                format!("{text} The lid setting is still changed: {e}"),
            )
        })
}

fn not_running() -> ExitCode {
    say(NOT_RUNNING);
    ExitCode::from(EXIT_NOT_RUNNING)
}

fn tray() -> ExitCode {
    let name = format!("keepwake-tray{}", std::env::consts::EXE_SUFFIX);
    // The real path, because a package manager may link only `keepwake` into its bin folder.
    let path = match std::env::current_exe().and_then(std::fs::canonicalize) {
        Ok(exe) => exe.with_file_name(name),
        Err(e) => {
            return fail(
                EXIT_ERROR,
                format!("Cannot find the folder of keepwake: {e}."),
            );
        }
    };
    let mut command = Process::new(&path);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Its own process group, so that Ctrl+C in this terminal does not end the tray app.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    match command.spawn() {
        Ok(_) => {
            say("The tray app is starting.");
            ExitCode::SUCCESS
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => fail(
            EXIT_ERROR,
            format!(
                "The tray app is not installed: {} does not exist. Install keepwake-tray in that folder.",
                path.display()
            ),
        ),
        Err(e) => fail(EXIT_ERROR, format!("Cannot start {}: {e}.", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(
        stopped: Result<Option<u32>, String>,
        left_changed: bool,
        restored: Result<(), String>,
    ) -> u8 {
        stop_result(stopped, left_changed, || restored).map_or_else(|(code, _)| code, |_| 0)
    }

    #[test]
    fn a_lid_start_names_the_command_that_restores_the_setting() {
        assert_eq!(lid_note(false), "");
        let note = lid_note(true);
        assert_eq!(note.is_empty(), cfg!(target_os = "linux"));
        assert_eq!(note.contains("'keepwake stop'"), !note.is_empty());
        assert_eq!(note.matches('\n').count(), usize::from(!note.is_empty()));
    }

    #[test]
    fn a_detached_session_that_ended_early_has_failed() {
        for reason in [
            EndReason::LowBattery(9),
            EndReason::Overheating,
            EndReason::GuardExited,
        ] {
            let (code, text) = hold_failure(Ok(reason)).unwrap();
            assert_eq!(code, EXIT_ERROR);
            assert!(text.contains("ended early"), "{text}");
        }
        assert_eq!(hold_failure(Ok(EndReason::TimeUp)), None);
        let lid = hold_failure(Err(StartError::Lid("no".into())));
        assert_eq!(lid, Some((EXIT_LID, "no".into())));
    }

    #[test]
    fn stop_warns_about_a_guard_only_if_it_knows_who_needs_it() {
        let status = Status::parse("ok 1 7 1798000000 0 while 0 1\n").unwrap();
        let report = |result: Result<&str, (u8, &str)>, status, guard| {
            let (mut out, mut err) = (vec![], vec![]);
            let result = result
                .map(str::to_owned)
                .map_err(|(c, t)| (c, t.to_owned()));
            let code = report_stop(result, || status, |_| guard, &mut out, &mut err);
            let text = |bytes| String::from_utf8(bytes).unwrap();
            (code, text(out), text(err))
        };
        let warning = format!("keepwake: {LID_GUARD_RUNS}\n");
        assert_eq!(
            report(Ok("Stopped."), Ok(None), true),
            (0, "Stopped.\n".into(), warning.clone())
        );
        assert_eq!(
            report(Err((EXIT_NOT_RUNNING, "")), Ok(Some(status)), true),
            (EXIT_NOT_RUNNING, "Not running.\n".into(), warning)
        );
        assert_eq!(
            report(Ok("Stopped."), Ok(None), false),
            (0, "Stopped.\n".into(), String::new())
        );
        // The new session did not answer. The guard can be its own.
        assert_eq!(
            report(Ok("Stopped."), Err("no answer".into()), true),
            (0, "Stopped.\n".into(), String::new())
        );
        // A session that hangs is not asked again.
        assert_eq!(
            report(Err((EXIT_ERROR, "It hangs.")), Ok(None), true),
            (EXIT_ERROR, String::new(), "keepwake: It hangs.\n".into())
        );
    }

    #[test]
    fn stop_restores_a_lid_setting_that_was_left_changed() {
        let failed = || Err("no".to_owned());
        assert_eq!(code(Ok(None), true, Ok(())), 0);
        assert_eq!(code(Ok(None), true, failed()), EXIT_LID);
        assert_eq!(code(Ok(None), false, failed()), EXIT_NOT_RUNNING);
        assert_eq!(code(Err("no".into()), true, Ok(())), EXIT_ERROR);
        assert_eq!(code(Ok(Some(7)), true, failed()), EXIT_LID);
        let restored = stop_result(Ok(Some(7)), true, || Ok(()));
        assert_eq!(
            restored,
            Ok("Stopped (pid 7). The lid setting is restored.".into())
        );
        let untouched = stop_result(Ok(Some(7)), false, || unreachable!());
        assert_eq!(untouched, Ok("Stopped (pid 7).".into()));
    }

    #[test]
    fn an_early_end_also_warns_about_a_lid_setting_that_was_left_changed() {
        for (left_changed, expected) in [
            (false, "keepwake: It ended.\n".to_owned()),
            (
                true,
                format!("keepwake: It ended.\nkeepwake: {LID_LEFT_CHANGED}\n"),
            ),
        ] {
            let mut err = vec![];
            let code = report_early_end("It ended.", left_changed, &mut err);
            assert_eq!(code, EXIT_ERROR);
            assert_eq!(String::from_utf8(err).unwrap(), expected);
        }
    }
}
