use std::ffi::OsString;

use crate::clock;
use crate::duration::{self, show};
use crate::platform::ProcessTarget;
use crate::session::{Limit, StartOptions};

pub const HELP: &str = "\
keepwake - keep the computer awake for a set time

Usage:
  keepwake start <duration>...         keep awake for 45s, 30m, 2h, 1d or 1h30m
  keepwake start --until <time>        keep awake until 18:00, 6pm or 6:30pm
  keepwake start --while <pid|name>    keep awake until a process exits
  keepwake status                      show the running session
  keepwake stop                        stop the running session
  keepwake tray                        open the tray app
  keepwake completions <shell>         print completions for a shell
  keepwake help [command]              show help

Options for start:
  -b, --background    run in the background
  -d, --display       keep the display on too
  -l, --lid           keep awake with the lid closed

  -h, --help          show help
  --version           show the version";

const HELP_START: &str = "\
keepwake start - keep the computer awake

Usage:
  keepwake start <duration>...         45s, 30m, 2h, 1d, 1h30m or 1h 30m (max 30d)
  keepwake start --until <time>        18:00, 6pm or 6:30pm, today or tomorrow
  keepwake start --while <pid|name>    until that process exits, or every process
                                       with that exact name

Give exactly one of a duration, --until and --while.

Options:
  -b, --background    run in the background
  -d, --display       keep the display on too
  -l, --lid           keep awake with the lid closed. The session stops at
                      the battery limit from the settings (10% by default)
                      or when the computer is too hot.

Exit codes:
  0  the session ended, or runs in the background
  1  error, or the session ended early
  2  the arguments are not valid
  4  a session already runs
  5  the lid setting is not available";

const HELP_STATUS: &str = "\
keepwake status - show the running session

Usage:
  keepwake status

The exit code is 0 if a session runs and 3 if none runs.";

const HELP_STOP: &str = "\
keepwake stop - stop the running session

Usage:
  keepwake stop

The exit code is 0 after a stop and 3 if no session runs.";

const HELP_TRAY: &str = "\
keepwake tray - open the tray app

Usage:
  keepwake tray

It starts keepwake-tray from the folder that holds keepwake.";

const HELP_COMPLETIONS: &str = "\
keepwake completions - print completions for a shell

Usage:
  keepwake completions <bash|zsh|fish|powershell>";

const HELP_HELP: &str = "\
keepwake help - show help

Usage:
  keepwake help [start|status|stop|tray|completions]";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// The text to print: the main help, or the help of one command.
    Help(&'static str),
    Version,
    Start {
        options: StartOptions,
        background: bool,
    },
    Status,
    Stop,
    Tray,
    Completions(Shell),
    /// Hidden: the detached session. The arguments after `__hold`.
    Hold(Vec<OsString>),
    /// Hidden: the lid guard.
    LidGuard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    PowerShell,
}

/// Parses the arguments after the program name. An error is a usage error (exit code 2).
pub fn parse(mut args: Vec<OsString>) -> Result<Command, String> {
    if args.is_empty() {
        return Ok(Command::Help(HELP));
    }
    if args[0] == HOLD {
        return Ok(Command::Hold(args.split_off(1)));
    }
    let args = args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "An argument is not valid UTF-8 text.")?;
    let name = args[0].as_str();
    let rest = &args[1..];
    if let (Some(text), ["-h" | "--help"]) = (help_for(name), strs(rest).as_slice()) {
        return Ok(Command::Help(text));
    }
    let alone = |command: Command| match rest.first() {
        None => Ok(command),
        Some(extra) => Err(format!(
            "'{name}' takes no arguments, but got '{}'.",
            show(extra)
        )),
    };
    match name {
        "-h" | "--help" => alone(Command::Help(HELP)),
        "--version" => alone(Command::Version),
        "status" => alone(Command::Status),
        "stop" => alone(Command::Stop),
        "tray" => alone(Command::Tray),
        LID_GUARD => alone(Command::LidGuard),
        "start" => parse_start(rest),
        "help" => match strs(rest)[..] {
            [] => Ok(Command::Help(HELP)),
            [command] => help_for(command)
                .map(Command::Help)
                .ok_or_else(|| unknown_command(command)),
            _ => Err("'help' takes one command.".into()),
        },
        "completions" => match strs(rest)[..] {
            ["bash"] => Ok(Command::Completions(Shell::Bash)),
            ["zsh"] => Ok(Command::Completions(Shell::Zsh)),
            ["fish"] => Ok(Command::Completions(Shell::Fish)),
            ["powershell"] => Ok(Command::Completions(Shell::PowerShell)),
            _ => Err("'completions' needs one shell: bash, zsh, fish or powershell.".into()),
        },
        _ => Err(unknown_command(name)),
    }
}

/// The hidden command of the detached session.
pub const HOLD: &str = "__hold";
/// The hidden command of the lid guard.
pub const LID_GUARD: &str = "__lid-guard";

fn strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

fn unknown_command(name: &str) -> String {
    format!("'{}' is not a keepwake command.", show(name))
}

fn help_for(command: &str) -> Option<&'static str> {
    Some(match command {
        "start" => HELP_START,
        "status" => HELP_STATUS,
        "stop" => HELP_STOP,
        "tray" => HELP_TRAY,
        "completions" => HELP_COMPLETIONS,
        "help" => HELP_HELP,
        _ => return None,
    })
}

fn parse_start(args: &[String]) -> Result<Command, String> {
    let (mut background, mut display, mut lid) = (false, false, false);
    let (mut until, mut process) = (None, None);
    let mut durations = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let repeated = match arg {
            "-b" | "--background" => std::mem::replace(&mut background, true),
            "-d" | "--display" => std::mem::replace(&mut display, true),
            "-l" | "--lid" => std::mem::replace(&mut lid, true),
            "--until" | "--while" => {
                let value = args
                    .next()
                    .filter(|v| !v.is_empty() && !v.starts_with('-'))
                    .ok_or(match arg {
                        "--until" => "'--until' needs a time, for example 18:00 or 6pm.",
                        _ => "'--while' needs a process number or a process name.",
                    })?;
                let slot = if arg == "--until" {
                    &mut until
                } else {
                    &mut process
                };
                slot.replace(value).is_some()
            }
            _ if arg.starts_with('-') => {
                let negative = arg[1..].starts_with(|c: char| c.is_ascii_digit());
                return Err(if negative {
                    format!("'{}': a duration cannot be negative.", show(arg))
                } else {
                    format!("'{}' is not an option of 'start'.", show(arg))
                });
            }
            _ => {
                durations.push(arg);
                false
            }
        };
        if repeated {
            return Err(format!("'{arg}' appears more than once."));
        }
    }
    let limit = match (durations.is_empty(), until, process) {
        (false, None, None) => Limit::For(duration::parse(&durations)?),
        (true, Some(time), None) => Limit::Until(clock::parse_until(time)?),
        (true, None, Some(target)) => Limit::While(parse_target(target)?),
        (true, None, None) => {
            return Err("'start' needs a time, for example: keepwake start 2h".into());
        }
        _ => return Err("Give only one of a duration, --until and --while.".into()),
    };
    Ok(Command::Start {
        options: StartOptions {
            limit,
            display,
            lid,
        },
        background,
    })
}

fn parse_target(text: &str) -> Result<ProcessTarget, String> {
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text
            .parse()
            .ok()
            .filter(|pid| (1..=i32::MAX as u32).contains(pid))
            .map(ProcessTarget::Pid)
            .ok_or_else(|| format!("'{}' is not a valid process number.", show(text)));
    }
    if text.contains('/') {
        return Err(format!(
            "'{}': give the process name without its folder.",
            show(text)
        ));
    }
    Ok(ProcessTarget::Name(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::ProcessTarget;
    use crate::session::Limit;

    fn run(args: &str) -> Result<Command, String> {
        parse(args.split_whitespace().map(OsString::from).collect())
    }

    fn start(limit: Limit, display: bool, lid: bool, background: bool) -> Command {
        Command::Start {
            options: StartOptions {
                limit,
                display,
                lid,
            },
            background,
        }
    }

    #[test]
    fn parses_every_command() {
        assert_eq!(run(""), Ok(Command::Help(HELP)));
        assert_eq!(run("help"), Ok(Command::Help(HELP)));
        assert_eq!(run("--help"), Ok(Command::Help(HELP)));
        assert_eq!(run("-h"), Ok(Command::Help(HELP)));
        assert_eq!(run("--version"), Ok(Command::Version));
        assert_eq!(run("status"), Ok(Command::Status));
        assert_eq!(run("stop"), Ok(Command::Stop));
        assert_eq!(run("tray"), Ok(Command::Tray));
        assert_eq!(run("__lid-guard"), Ok(Command::LidGuard));
        for (name, shell) in [
            ("bash", Shell::Bash),
            ("zsh", Shell::Zsh),
            ("fish", Shell::Fish),
            ("powershell", Shell::PowerShell),
        ] {
            assert_eq!(
                run(&format!("completions {name}")),
                Ok(Command::Completions(shell))
            );
        }
    }

    #[test]
    fn every_command_has_help() {
        for name in ["start", "status", "stop", "tray", "completions", "help"] {
            let Ok(Command::Help(text)) = run(&format!("help {name}")) else {
                panic!("no help for {name}");
            };
            assert!(text.contains(name), "{text}");
            assert_eq!(run(&format!("{name} --help")), Ok(Command::Help(text)));
            assert_eq!(run(&format!("{name} -h")), Ok(Command::Help(text)));
        }
        assert!(run("help nothing").is_err());
        assert!(run("help start stop").is_err());
    }

    #[test]
    fn parses_start() {
        assert_eq!(
            run("start 1h 30m"),
            Ok(start(Limit::For(5_400), false, false, false))
        );
        assert_eq!(
            run("start -b 1h -d 30m --lid"),
            Ok(start(Limit::For(5_400), true, true, true))
        );
        assert_eq!(
            run("start --while 123 --background --display"),
            Ok(start(
                Limit::While(ProcessTarget::Pid(123)),
                true,
                false,
                true
            ))
        );
        assert_eq!(
            run("start -l --while 7zip"),
            Ok(start(
                Limit::While(ProcessTarget::Name("7zip".into())),
                false,
                true,
                false
            ))
        );
    }

    #[test]
    fn rejects_bad_start_arguments() {
        for bad in [
            "start",
            "start -b",
            "start 30m --until 18:00",
            "start 30m --while 5",
            "start --while 5 --until 6pm",
            "start --until",
            "start --until -b",
            "start --until 25:00",
            "start --until 6pm --until 7pm",
            "start --while",
            "start --while -b",
            "start --while 0",
            "start --while 99999999999",
            "start --while /bin/ls",
            "start -b -b 1h",
            "start -d --display 1h",
            "start -5m",
            "start --forever",
            "start 1h1h",
            "start 1x",
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
        for empty in ["--while", "--until"] {
            assert!(parse(vec!["start".into(), empty.into(), "".into()]).is_err());
        }
        assert!(run("start -5m").unwrap_err().contains("negative"));
    }

    #[test]
    fn rejects_other_arguments() {
        for bad in [
            "30m",
            "run",
            "--forever",
            "status now",
            "stop now",
            "tray now",
            "completions",
            "completions tcsh",
            "completions bash zsh",
            "--version now",
            "__lid-guard now",
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
        let err = parse(vec!["\u{1b}[2J".into()]).unwrap_err();
        assert!(!err.contains('\u{1b}'), "{err:?}");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_text_that_is_not_utf8() {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse(vec![OsString::from_vec(vec![0xff])]).is_err());
    }
}
