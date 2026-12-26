//! What the menu and the window show, and what a start runs. No GUI types, so it has tests.

use keepwake::early_end::{Cause, EarlyEnd};
use keepwake::protocol::Status;
use keepwake::settings::Settings;
use keepwake::{duration, platform};

use crate::launch;

/// Menu label and duration argument of each one-click start.
pub const PRESETS: [(&str, &str); 4] = [
    ("Start for 30 minutes", "30m"),
    ("Start for 1 hour", "1h"),
    ("Start for 2 hours", "2h"),
    ("Start for 4 hours", "4h"),
];

pub const DISPLAY_LABEL: &str = "Keep screen on";
pub const LID_LABEL: &str = "Keep running with lid closed";
pub const LID_LEFT: &str = "An earlier session left the lid setting changed.";
pub const DESKTOP_LOST: &str = "The desktop can still put the computer or its screen to sleep.";
pub const RESTORE_LABEL: &str = "Restore lid setting";
pub const QUIT_NOTE: &str = "Quitting does not end the session";
pub const STOP_LABEL: &str = "Stop";
pub const SETTINGS_LABEL: &str = "Settings...";
pub const QUIT_LABEL: &str = "Quit";
pub const NAME: &str = "keepwake";
const IDLE: &str = "Not keeping awake";
pub const STATUS_UNKNOWN: &str = "The session status is not known.";
pub const STOP_FAILED: &str = "The session did not stop. End the keepwake process yourself.";
pub const LID_NOT_BACK: &str = "The session ended, but the lid setting is not back yet.";
const STOP_UNANSWERED: &str = "keepwake could not stop the session. Try again.";
const NO_SETTINGS: &str = "keepwake cannot use its settings file. Check the file.";
const NO_DURATION: &str = "Enter a duration, such as 30m or 1h30m.";

/// What a menu item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The duration argument of a preset.
    Start(&'static str),
    ToggleDisplay,
    ToggleLid,
    Stop,
    RestoreLid,
    Settings,
    Quit,
}

/// The session as last read: running, not running, or unreadable.
pub type Session = Result<Option<Status>, String>;

pub fn running(session: &Session) -> Option<&Status> {
    session.as_ref().ok().and_then(Option::as_ref)
}

pub fn status_line(session: &Session, now: u64) -> String {
    match session {
        Err(message) => message.clone(),
        Ok(None) => IDLE.into(),
        Ok(Some(status)) => match status.end {
            Some(end) => format!("Awake: {} left", time_left(end.saturating_sub(now))),
            None => "Awake until a process exits".into(),
        },
    }
}

/// The core's own text has the full path, which the window does not show.
pub fn settings_problem(bad_line: Option<usize>) -> String {
    match bad_line {
        Some(number) => format!("Check line {number} of the keepwake settings file."),
        None => NO_SETTINGS.into(),
    }
}

/// Why a stop failed, from what is there afterwards. The core's own text has a process number.
pub fn stop_problem(session_runs: bool, lid_changed: bool) -> String {
    match (session_runs, lid_changed) {
        (true, _) => STOP_FAILED,
        (false, true) => LID_NOT_BACK,
        (false, false) => STOP_UNANSWERED,
    }
    .into()
}

/// Rounds up to whole minutes, so the line never says 0 while a session runs.
fn time_left(secs: u64) -> String {
    duration::format(secs.div_ceil(60).max(1) * 60)
}

/// Everything that the menu and the window draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// The window's headline.
    pub status: String,
    /// The end time of a timed session.
    pub ends: Option<String>,
    /// Why the last session ended early, while none runs.
    pub early_end: Option<String>,
    /// The one status line of the menu, which also has to carry errors.
    pub menu: String,
    pub running: bool,
    pub busy: Option<Job>,
    pub display: bool,
    pub lid: bool,
    pub can_start: bool,
    pub can_stop: bool,
    pub can_switch: bool,
    /// An earlier session left the lid setting changed.
    pub lid_left: bool,
    pub can_restore: bool,
    /// A session runs, but the desktop does not hold its request.
    pub desktop_lost: bool,
}

/// A start or a stop that has not finished. A lid start can wait for a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Start,
    Stop,
    Restore,
}

pub fn view(
    session: &Session,
    settings: &Result<Settings, String>,
    busy: Option<Job>,
    lid_left: bool,
    early_end: Option<&EarlyEnd>,
    error: Option<&str>,
    now: u64,
) -> View {
    let running = running(session);
    // A running session cannot change, so its own values show and the switches are locked.
    let (display, lid) = match (running, settings) {
        (Some(status), _) => (status.display, status.lid),
        (None, Ok(settings)) => (settings.display, settings.lid),
        (None, Err(_)) => (false, false),
    };
    let idle = busy.is_none() && matches!(session, Ok(None));
    let status = match busy {
        Some(Job::Start) => "Starting...".into(),
        Some(Job::Stop) => "Stopping...".into(),
        Some(Job::Restore) => "Restoring the lid setting...".into(),
        None => status_line(session, now),
    };
    let time = running
        .and_then(|status| status.end)
        .filter(|_| busy.is_none())
        .map(platform::local_time);
    let early_end = early_end.filter(|_| idle);
    let menu = match (busy, error, settings, early_end, &time) {
        (Some(_), ..) => status.clone(),
        (None, Some(error), ..) => error.into(),
        (None, None, Err(message), ..) if idle => message.clone(),
        (None, None, _, Some(end), _) => short_end(end.cause),
        (None, None, _, None, Some(time)) => format!("{status}, ends {time}"),
        (None, None, _, None, None) => status.clone(),
    };
    View {
        status,
        ends: time.map(|time| format!("Ends {time}")),
        early_end: early_end.map(EarlyEnd::to_string),
        menu,
        running: running.is_some(),
        busy,
        display,
        lid,
        can_start: idle && settings.is_ok(),
        can_stop: busy.is_none() && running.is_some(),
        can_switch: idle && settings.is_ok(),
        lid_left,
        // `keepwake stop` ends a running session first, so the restore waits until none runs.
        can_restore: lid_left && idle,
        desktop_lost: false,
    }
}

/// The core's sentence is too wide for a menu item.
fn short_end(cause: Cause) -> String {
    match cause {
        Cause::Battery(percent) => format!("Ended early: battery at {percent}%"),
        Cause::Heat => "Ended early: the computer was too hot".into(),
        Cause::Guard => "Ended early: the lid guard stopped".into(),
        Cause::Error => "Ended early: an error occurred".into(),
        Cause::Killed => "Ended early: it stopped unexpectedly".into(),
    }
}

/// The `keepwake` arguments for the text of the duration field.
pub fn start_from_text(text: &str, display: bool, lid: bool) -> Result<Vec<String>, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Err(NO_DURATION.into());
    }
    duration::parse(&words)?;
    Ok(launch::start_args(&words, display, lid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepwake::early_end::Cause;
    use keepwake::protocol::Mode;

    fn session(end: Option<u64>) -> Session {
        Ok(Some(Status {
            pid: 42,
            start: 1_000,
            end,
            mode: if end.is_some() {
                Mode::For
            } else {
                Mode::While
            },
            display: true,
            lid: false,
        }))
    }

    #[test]
    fn status_line_shows_time_left_in_whole_minutes() {
        assert_eq!(
            status_line(&session(Some(5_800)), 1_000),
            "Awake: 1h 20m left"
        );
        assert_eq!(
            status_line(&session(Some(5_801)), 1_000),
            "Awake: 1h 21m left"
        );
        assert_eq!(status_line(&session(Some(1_001)), 1_000), "Awake: 1m left");
        assert_eq!(status_line(&session(Some(900)), 1_000), "Awake: 1m left");
        assert_eq!(
            status_line(&session(None), 1_000),
            "Awake until a process exits"
        );
        assert_eq!(status_line(&Ok(None), 1_000), IDLE);
        assert_eq!(
            status_line(&Err("Cannot read".into()), 1_000),
            "Cannot read"
        );
    }

    #[test]
    fn a_running_session_shows_its_own_locked_switches() {
        let settings = Ok(Settings {
            display: false,
            lid: true,
            ..Settings::default()
        });
        let running = view(
            &session(Some(4_600)),
            &settings,
            None,
            false,
            None,
            None,
            1_000,
        );
        assert_eq!(
            (running.display, running.lid, running.can_switch),
            (true, false, false)
        );
        assert!(running.can_stop && !running.can_start);

        let idle = view(&Ok(None), &settings, None, false, None, None, 1_000);
        assert_eq!(
            (idle.display, idle.lid, idle.can_switch),
            (false, true, true)
        );
        assert!(idle.can_start && !idle.can_stop);
    }

    #[test]
    fn nothing_can_be_clicked_twice_while_a_job_runs() {
        let settings = Ok(Settings::default());
        let starting = view(
            &Ok(None),
            &settings,
            Some(Job::Start),
            false,
            None,
            None,
            1_000,
        );
        assert_eq!(starting.status, "Starting...");
        assert!(!starting.can_start && !starting.can_stop && !starting.can_switch);
    }

    #[test]
    fn a_bad_settings_file_is_named_and_blocks_starting() {
        let idle = view(
            &Ok(None),
            &Err("Check line 2.".into()),
            None,
            false,
            None,
            None,
            1_000,
        );
        assert_eq!(
            (idle.status.as_str(), idle.menu.as_str()),
            (IDLE, "Check line 2.")
        );
        assert!(!idle.can_start && !idle.can_switch);
    }

    #[test]
    fn a_changed_lid_setting_can_be_restored_only_when_no_session_runs() {
        let settings = Ok(Settings::default());
        let idle = view(&Ok(None), &settings, None, true, None, None, 1_000);
        assert!(idle.lid_left && idle.can_restore);

        let running = view(
            &session(Some(4_600)),
            &settings,
            None,
            true,
            None,
            None,
            1_000,
        );
        assert!(running.lid_left && !running.can_restore);

        let restoring = view(
            &Ok(None),
            &settings,
            Some(Job::Restore),
            true,
            None,
            None,
            1_000,
        );
        assert!(!restoring.can_restore && !restoring.can_start);
    }

    #[test]
    fn an_early_end_shows_only_while_no_session_runs() {
        let settings = Ok(Settings::default());
        let end = EarlyEnd {
            at: 5_000,
            cause: Cause::Battery(9),
        };
        let idle = view(&Ok(None), &settings, None, false, Some(&end), None, 1_000);
        assert_eq!(idle.early_end, Some(end.to_string()));
        // The menu has room for the cause only.
        assert_eq!(idle.menu, "Ended early: battery at 9%");
        assert_eq!(
            short_end(Cause::Killed),
            "Ended early: it stopped unexpectedly"
        );
        let running = view(
            &session(Some(4_600)),
            &settings,
            None,
            false,
            Some(&end),
            None,
            1_000,
        );
        assert_eq!(
            (running.status.as_str(), running.early_end),
            ("Awake: 1h left", None)
        );
    }

    #[test]
    fn a_timed_session_shows_its_end_time() {
        let settings = Ok(Settings::default());
        let timed = view(
            &session(Some(4_600)),
            &settings,
            None,
            false,
            None,
            None,
            1_000,
        );
        let time = platform::local_time(4_600);
        assert_eq!(timed.ends, Some(format!("Ends {time}")));
        assert_eq!(timed.menu, format!("Awake: 1h left, ends {time}"));
        let watching = view(&session(None), &settings, None, false, None, None, 1_000);
        assert_eq!(watching.ends, None);
    }

    #[test]
    fn a_running_job_hides_the_last_error_from_the_menu() {
        let settings = Ok(Settings::default());
        let idle = view(
            &Ok(None),
            &settings,
            None,
            false,
            None,
            Some("It failed."),
            1_000,
        );
        assert_eq!(
            (idle.menu.as_str(), idle.status.as_str()),
            ("It failed.", IDLE)
        );
        let starting = view(
            &Ok(None),
            &settings,
            Some(Job::Start),
            false,
            None,
            Some("It failed."),
            1_000,
        );
        assert_eq!(starting.menu, "Starting...");
    }

    #[test]
    fn a_failed_stop_says_what_is_left_to_do() {
        assert_eq!(stop_problem(true, false), STOP_FAILED);
        assert_eq!(stop_problem(true, true), STOP_FAILED);
        assert_eq!(stop_problem(false, true), LID_NOT_BACK);
        assert_eq!(stop_problem(false, false), STOP_UNANSWERED);
    }

    #[test]
    fn presets_pass_the_core_parser() {
        for (_, arg) in PRESETS {
            assert!(start_from_text(arg, false, false).is_ok(), "{arg}");
        }
    }

    #[test]
    fn the_field_gives_the_same_messages_as_the_core() {
        assert_eq!(
            start_from_text("  ", false, false).unwrap_err(),
            NO_DURATION
        );
        for bad in ["30", "1H", "1h 1h", "31d", "1h;rm"] {
            let words: Vec<&str> = bad.split_whitespace().collect();
            assert_eq!(
                start_from_text(bad, false, false).unwrap_err(),
                duration::parse(&words).unwrap_err()
            );
        }
        assert_eq!(
            start_from_text(" 1h  30m ", true, false).unwrap(),
            ["start", "1h", "30m", "--background", "--display"]
        );
    }
}
